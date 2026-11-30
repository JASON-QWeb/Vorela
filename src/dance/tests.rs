use super::*;
use crate::{
    audience,
    library::BgmTrack,
    output,
    session::{Receivers, Run},
    speech::{self, Job},
    state::Inner,
};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{sync::broadcast, time::timeout};

const CLIENT: &str = "owning-stage-client";

fn studio() -> (TempDir, App, Uuid) {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().into()).unwrap();
    let id = Uuid::new_v4();
    let clip = Clip {
        id,
        title: "Dance".into(),
        ext: "mp4".into(),
        duration: to_raw_value(&12.0).unwrap(),
    };
    config::write_json(&app.dir.join("dances.json"), &[clip]).unwrap();
    {
        let mut screen = lock(&app.screen);
        screen.lease = CLIENT.into();
        screen.seen = Some(Instant::now());
    }
    (dir, app, id)
}

fn live(app: &App) -> (Arc<Run>, Receivers) {
    let (run, rx) = Run::new();
    *lock(&app.run) = Some(run.clone());
    app.phase("live", "ready");
    (run, rx)
}

async fn start_clip(app: &App, clip: Uuid) -> Uuid {
    let _ = play(State(app.clone()), Path(clip)).await.unwrap();
    lock(&app.screen).dance.as_ref().unwrap().id
}

async fn receipt(app: &App, id: Uuid, client: &str, state: &str) {
    let _ = report(
        State(app.clone()),
        Path(id),
        Json(Receipt {
            client: client.into(),
            state: state.into(),
        }),
    )
    .await;
}

async fn finish(app: &App, id: Uuid, how: &str) {
    if how == "stop" {
        let _ = stop(State(app.clone()), Path(id)).await;
    } else {
        receipt(app, id, CLIENT, how).await;
    }
}

fn gift(app: &App, author: &str, name: &str, count: u32) {
    let input = serde_json::from_value(json!({
        "id": Uuid::new_v4(), "kind":"gift", "author":author, "gift_name":name, "gift_count":count,
    }))
    .unwrap();
    assert!(audience::receive(app, input, "local").unwrap());
}

async fn thanks(app: &App, run: &Run) -> Vec<String> {
    let mut lines = Vec::new();
    while lock(&run.dance_gifts).pending() != 0 {
        let offer = timeout(Duration::from_secs(1), gifts::offer(app, run))
            .await
            .unwrap();
        let Job::DanceThanks(line) = offer.job else {
            panic!("expected dance thanks")
        };
        gifts::complete(run, line.id);
        lines.push(line.text);
    }
    lines
}

fn change(events: &mut broadcast::Receiver<Value>, dancing: bool) -> Value {
    let event = events.try_recv().unwrap();
    assert_eq!(event["event"], "dance_state");
    let bgm = events.try_recv().unwrap();
    assert_eq!(bgm["event"], "bgm_state");
    assert_eq!(bgm["bgm"]["paused_for_dance"], dancing);
    let subtitle = events.try_recv().unwrap();
    assert_eq!(subtitle["event"], "subtitle_state");
    assert_eq!(subtitle["media_version"], event["media_version"]);
    event["dance"].clone()
}

#[tokio::test]
async fn broadcasts_dance_transitions_and_resumes_the_same_bgm() {
    let (_dir, app, clip) = studio();
    let bgm_id = Uuid::new_v4();
    {
        let mut screen = lock(&app.screen);
        screen.bgm_enabled = true;
        screen.requested_bgm = Some(BgmTrack {
            id: bgm_id,
            title: "BGM".into(),
            duration_ms: 9000,
            source_ext: "wav".into(),
            online: None,
        });
    }
    let before = output::bgm_snapshot(&app);
    assert!(lock(&app.view).bgm_playing);
    let mut events = app.stage_tx.subscribe();
    let id = start_clip(&app, clip).await;
    let dance = change(&mut events, true);
    assert_eq!(dance["id"], id.to_string());
    assert!(dance["started"].is_null());
    assert!(!lock(&app.view).bgm_playing);
    assert_eq!(lock(&app.view).current_bgm, "BGM");
    receipt(&app, id, "other-stage", "ended").await;
    receipt(&app, id, CLIENT, "playing").await;
    assert!(change(&mut events, true)["started"].is_u64());
    receipt(&app, id, CLIENT, "playing").await;
    assert!(events.try_recv().is_err());

    let replacement = start_clip(&app, clip).await;
    assert_eq!(change(&mut events, true)["id"], replacement.to_string());
    finish(&app, id, "error").await;
    assert!(events.try_recv().is_err());
    finish(&app, replacement, "stop").await;
    assert!(change(&mut events, false).is_null());
    assert_eq!(output::bgm_snapshot(&app), before);
    assert!(lock(&app.view).bgm_playing);
}

#[tokio::test]
async fn every_terminal_path_thanks_buffered_gifts_once_and_joins_stay_quiet() {
    let (_dir, app, clip) = studio();
    let (run, _rx) = live(&app);
    for how in ["stop", "ended", "error"] {
        let id = start_clip(&app, clip).await;
        let join =
            serde_json::from_value(json!({"id": Uuid::new_v4(), "kind":"join", "author":"小美"}))
                .unwrap();
        assert!(audience::receive(&app, join, "local").unwrap());
        gift(&app, "小明", "玫瑰", 2);
        gift(&app, "小明", "玫瑰", 3);
        gift(&app, "Alice", "火箭", 1);
        assert!(run.offers.pop(&app, false).is_none() && run.offers.pop(&app, true).is_none());
        assert_eq!(lock(&app.view).events.back().unwrap().kind, "礼物暂存");
        finish(&app, id, how).await;
        let lines = thanks(&app, &run).await;
        assert_eq!(lines, ["谢谢小明送的5个玫瑰、热心老板送的火箭！"]);
        finish(&app, id, how).await;
        assert!(run.offers.pop(&app, true).is_none());
        if how == "error" {
            assert!(
                lock(&app.view)
                    .events
                    .iter()
                    .any(|e| e.text == "视频播放失败 · Dance")
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gift_racing_the_final_receipt_is_acknowledged_exactly_once() {
    let (_dir, app, clip) = studio();
    let (run, _rx) = live(&app);
    for _ in 0..12 {
        let id = start_clip(&app, clip).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let incoming = tokio::spawn({
            let app = app.clone();
            let ready = barrier.clone();
            async move {
                ready.wait().await;
                gift(&app, "小明", "玫瑰", 2);
            }
        });
        barrier.wait().await;
        finish(&app, id, "ended").await;
        incoming.await.unwrap();
        let held = thanks(&app, &run).await;
        match run.offers.pop(&app, true).map(|o| o.job) {
            None => assert_eq!(held, ["谢谢小明送的2个玫瑰！"]),
            Some(Job::AutoReply {
                event: crate::replies::Event::Gift { count, .. },
                ..
            }) => {
                assert!(held.is_empty());
                assert_eq!(count, 2);
            }
            _ => panic!("expected a gift acknowledgement"),
        }
        assert!(run.offers.pop(&app, true).is_none());
    }
}

#[tokio::test]
async fn bounded_gift_detail_still_acknowledges_overflow_and_fits_the_voice_service() {
    let (_dir, app, clip) = studio();
    let (run, _rx) = live(&app);
    let id = start_clip(&app, clip).await;
    let name = "花".repeat(200);
    for i in 0..100 {
        gift(&app, &format!("观众{i:03}"), &name, 1);
    }
    gift(&app, "观众000", &name, 2);
    gift(&app, "后来者", "玫瑰", 7);
    finish(&app, id, "ended").await;
    let lines = thanks(&app, &run).await;
    assert!(lines.iter().all(|s| s.chars().count() <= 500));
    let spoken = lines.join("");
    assert!(spoken.contains("观众000送的3个"));
    for i in 0..100 {
        assert_eq!(spoken.matches(&format!("观众{i:03}送的")).count(), 1);
    }
    assert!(spoken.contains("还有7份礼物"));
}

#[tokio::test]
async fn stop_interrupt_and_disabled_thanks_clear_the_held_batch() {
    let (_dir, app, clip) = studio();
    let (run, _rx) = live(&app);
    for reason in ["disabled", "system", "interrupt", "stop"] {
        let id = start_clip(&app, clip).await;
        gift(&app, "小明", "玫瑰", 1);
        match reason {
            "disabled" => lock(&app.conf).auto_thank_gifts = false,
            "system" => lock(&app.conf).tts_mode = "system".into(),
            "interrupt" => speech::interrupt(&app).unwrap(),
            _ => crate::session::stop(&app).unwrap(),
        }
        finish(&app, id, "stop").await;
        assert!(run.offers.pop(&app, true).is_none());
        assert_eq!(lock(&run.dance_gifts).pending(), 0);
        *lock(&app.conf) = config::Settings::default();
    }
}

#[tokio::test]
async fn priority_backpressure_preserves_thanks_and_an_interrupt_cancels_waiters() {
    let (_dir, app, clip) = studio();
    let (run, _rx) = live(&app);
    for interrupt in [false, true] {
        let capacity = speech::queue::GIFT_CAPACITY;
        for _ in 0..capacity {
            speech::enqueue_in(&app, &run, Job::Speak("queued".into()), true).unwrap();
        }
        let id = start_clip(&app, clip).await;
        gift(&app, "小明", "玫瑰", 2);
        finish(&app, id, "ended").await;
        if interrupt {
            speech::interrupt(&app).unwrap();
        }
        if !interrupt {
            for _ in 0..capacity {
                assert!(matches!(
                    run.offers.pop(&app, true).unwrap().job,
                    Job::Speak(_)
                ));
            }
        }
        if interrupt {
            assert_eq!(lock(&run.dance_gifts).pending(), 0);
        } else {
            assert_eq!(thanks(&app, &run).await, ["谢谢小明送的2个玫瑰！"]);
        }
    }
}

#[tokio::test]
async fn queued_song_waits_for_dance_and_active_singing_rejects_a_dance() {
    let (_dir, app, clip) = studio();
    let (run, mut rx) = live(&app);
    let id = start_clip(&app, clip).await;
    let track = Uuid::new_v4();
    let tracks = app.dir.join("tracks");
    std::fs::create_dir_all(&tracks).unwrap();
    std::fs::write(
        tracks.join(format!("{track}.pcm")),
        vec![0; audio::FRAME * 50],
    )
    .unwrap();
    config::write_json(
        &app.dir.join("tracks.json"),
        &json!([{"id":track,"title":"Song","duration_ms":1000}]),
    )
    .unwrap();
    lock(&app.conf).tts_mode = "system".into();
    speech::enqueue_in(&app, &run, Job::Track(track), false).unwrap();
    let worker = tokio::spawn(speech::worker(app.clone(), run.clone()));
    tokio::task::yield_now().await;
    assert_eq!(lock(&app.view).pending, 1);
    assert!(rx.wire.try_recv().is_err());
    finish(&app, id, "ended").await;
    timeout(Duration::from_secs(2), rx.wire.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(run.singing.load(Ordering::SeqCst));
    let mut events = app.stage_tx.subscribe();
    let error = play(State(app.clone()), Path(clip))
        .await
        .unwrap_err()
        .into_response();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(error.into_body(), 4096).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"],
        "正在演唱，请先打断播出再播放舞蹈"
    );
    assert!(!app.is_dancing());
    assert!(events.try_recv().is_err());
    run.stop.cancel();
    worker.await.unwrap();
}

#[tokio::test]
async fn director_and_choreo_resume_only_after_dance() {
    let (_dir, app, clip) = studio();
    let (run, mut rx) = live(&app);
    let id = start_clip(&app, clip).await;
    let track = Uuid::new_v4();
    config::write_json(
        &app.dir.join("tracks.json"),
        &json!([{"id":track,"title":"Song","duration_ms":1000}]),
    )
    .unwrap();
    {
        let mut cfg = lock(&app.conf);
        cfg.auto_sing = true;
        cfg.actions = vec!["Wave".into()];
    }
    run.last_activity_ms.store(1, Ordering::Relaxed);
    run.last_song_end_ms.store(1, Ordering::Relaxed);
    crate::choreo::enable(&app, true).unwrap();
    let choreo = tokio::spawn(crate::choreo::worker(app.clone(), run.clone()));
    let director = tokio::spawn(crate::director::worker(app.clone(), run.clone()));
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(run.offers.pop(&app, false).is_none() && rx.wire.try_recv().is_err());
    finish(&app, id, "stop").await;
    let offer = timeout(Duration::from_secs(2), run.offers.next(&app))
        .await
        .unwrap()
        .0;
    assert!(matches!(offer.job, Job::Track(id) if id == track));
    assert!(
        timeout(Duration::from_secs(2), rx.wire.recv())
            .await
            .unwrap()
            .is_some()
    );
    run.stop.cancel();
    choreo.await.unwrap();
    director.await.unwrap();
}

fn heartbeat(app: &App, client: &str, status: &str, force: bool) -> Value {
    let epoch = lock(&app.screen).lease_epoch;
    output::heartbeat(
        app,
        serde_json::from_value(
            json!({ "client":client, "status":status, "force":force, "lease_epoch":epoch }),
        )
        .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn lease_loss_load_and_play_deadlines_all_settle_once() {
    for why in ["release", "takeover", "lease", "loading", "duration"] {
        let (_dir, app, clip) = studio();
        let (run, _rx) = live(&app);
        let id = start_clip(&app, clip).await;
        gift(&app, "小明", "花", 3);
        let mut events = app.stage_tx.subscribe();
        assert_eq!(
            heartbeat(&app, "second-stage-client", "released", true)["owner"],
            false
        );
        assert!(app.is_dancing());
        match why {
            "release" => {
                assert_eq!(heartbeat(&app, CLIENT, "released", false)["owner"], false);
            }
            "takeover" => {
                assert_eq!(
                    heartbeat(&app, "second-stage-client", "standby", true)["owner"],
                    true
                );
            }
            _ => {
                let time = Instant::now();
                {
                    let mut screen = lock(&app.screen);
                    match why {
                        "lease" => screen.seen = Some(time - LEASE),
                        "loading" => screen.dance.as_mut().unwrap().requested_at = time - LOAD,
                        _ => {
                            screen.dance.as_mut().unwrap().started_at =
                                Some(time - Duration::from_secs(12) - END_GRACE)
                        }
                    }
                }
                if why == "loading" {
                    receipt(&app, id, CLIENT, "playing").await;
                } else {
                    expire(&app, &mut Media::lock(&app), time);
                }
            }
        }
        finish(&app, id, "ended").await;
        assert!(!app.is_dancing(), "{why}");
        assert_eq!(thanks(&app, &run).await, ["谢谢小明送的3个花！"]);
        let mut clears = 0;
        let mut resumes = 0;
        while let Ok(e) = events.try_recv() {
            clears += usize::from(e["event"] == "dance_state" && e["dance"].is_null());
            resumes +=
                usize::from(e["event"] == "bgm_state" && e["bgm"]["paused_for_dance"] == false);
        }
        assert_eq!((clears, resumes), (1, 1), "{why}");
    }
}

#[tokio::test]
async fn reconnect_keeps_gifts_until_delivery_or_permanent_stop() {
    let (_dir, app, clip) = studio();
    let (run, _rx) = live(&app);
    let id = start_clip(&app, clip).await;
    gift(&app, "小明", "玫瑰", 1);
    app.phase("reconnecting", "");
    speech::reset_stream(&app, &run, &mut Media::lock(&app));
    gift(&app, "小明", "玫瑰", 2);
    finish(&app, id, "ended").await;
    gift(&app, "小红", "花", 4);
    assert!(futures_util::poll!(Box::pin(gifts::offer(&app, &run))).is_pending());
    app.phase("live", "");
    let first = gifts::offer(&app, &run).await;
    let Job::DanceThanks(line) = first.job else {
        panic!()
    };
    assert_eq!(line.text, "谢谢小明送的3个玫瑰！");
    speech::reset_stream(&app, &run, &mut Media::lock(&app));
    let retry = gifts::offer(&app, &run).await;
    let Job::DanceThanks(same_line) = retry.job else {
        panic!()
    };
    assert_eq!(same_line.id, line.id);
    assert_ne!(first.epoch, retry.epoch);
    crate::session::stop(&app).unwrap();
    gifts::discard(&app, &run, false);
    assert_eq!(lock(&run.dance_gifts).pending(), 0);
    assert_eq!(
        lock(&app.view)
            .events
            .iter()
            .filter(|e| e.text.contains("仍有7份礼物"))
            .count(),
        1
    );
}

#[tokio::test]
async fn read_policy_bounds_durable_lines_and_counts_every_overflow_gift() {
    let (_dir, app, clip) = studio();
    let (run, _rx) = live(&app);
    {
        let mut cfg = lock(&app.conf);
        cfg.auto_thank_gifts = false;
        cfg.audience_mode = "read".into();
    }
    for n in 0..130 {
        let id = start_clip(&app, clip).await;
        gift(&app, "小明", "玫瑰", n + 1);
        finish(&app, id, "ended").await;
        assert!(lock(&run.dance_gifts).pending() <= 101);
    }
    let lines = thanks(&app, &run).await;
    assert_eq!(lines.len(), 101);
    assert_eq!(
        lines[99],
        audience::read_gift(false, Some("小明"), "玫瑰", 100)
    );
    assert_eq!(lines.last().unwrap(), "还有3465份礼物，也一起谢谢大家！");
    assert!(
        lock(&app.view)
            .events
            .iter()
            .any(|e| e.text.contains("130份礼物计入汇总"))
    );
    for id in ["a".repeat(251), "界".repeat(84)] {
        let event = json!({"id":"same-event","kind":"gift","author":"小明","gift_name":"花","viewer_id":id});
        assert!(audience::receive(&app, serde_json::from_value(event).unwrap(), "local").is_err());
    }
    let event = json!({"id":"same-event","kind":"gift","author":"小明","gift_name":"花","viewer_id":"a".repeat(250)});
    assert!(audience::receive(&app, serde_json::from_value(event).unwrap(), "local").unwrap());
}

#[tokio::test]
async fn failed_synthesis_reports_each_line_and_continues_the_batch() {
    let (_dir, app, clip) = studio();
    let (run, _rx) = live(&app);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    {
        let mut cfg = lock(&app.conf);
        cfg.tts_endpoint = format!("http://{}/", listener.local_addr().unwrap());
        cfg.auto_thank_gifts = false;
        cfg.audience_mode = "read".into();
    }
    let (tx, mut spoken) = tokio::sync::mpsc::channel(2);
    let api = axum::Router::new().route(
        "/",
        axum::routing::post(move |Json(body): Json<Value>| {
            let tx = tx.clone();
            async move {
                tx.send(body["input"].clone()).await.unwrap();
                StatusCode::SERVICE_UNAVAILABLE
            }
        }),
    );
    let service = tokio::spawn(axum::serve(listener, api).into_future());
    let id = start_clip(&app, clip).await;
    gift(&app, "小明", "花", 2);
    gift(&app, "小红", "糖", 3);
    finish(&app, id, "ended").await;
    let worker = tokio::spawn(speech::worker(app.clone(), run.clone()));
    for line in ["谢谢小明送的2个花", "谢谢小红送的3个糖"] {
        assert_eq!(
            timeout(Duration::from_secs(2), spoken.recv())
                .await
                .unwrap()
                .unwrap(),
            line
        );
    }
    timeout(Duration::from_secs(2), async {
        while lock(&run.dance_gifts).pending() > 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    run.stop.cancel();
    worker.await.unwrap();
    service.abort();
    assert_eq!(
        lock(&app.view)
            .events
            .iter()
            .filter(|e| e.text.contains("本条答谢失败") && e.text.contains("503"))
            .count(),
        2
    );
}

#[tokio::test]
async fn in_flight_speech_holds_pcm_cursor_until_the_dance_settles() {
    let (_dir, app, clip) = studio();
    let (run, mut rx) = live(&app);
    let frames: Vec<u8> = (0..25).flat_map(|i| vec![i; audio::FRAME]).collect();
    speech::enqueue_in(&app, &run, Job::Media(frames.into(), "voice".into()), false).unwrap();
    let worker = tokio::spawn(speech::worker(app.clone(), run.clone()));
    let mut sent = Vec::new();
    while sent.is_empty() {
        if let crate::wire::Command::Audio(b) = rx.wire.recv().await.unwrap().cmd {
            sent.push(b[0]);
        }
    }
    let id = start_clip(&app, clip).await;
    while let Ok(p) = rx.wire.try_recv() {
        if let crate::wire::Command::Audio(b) = p.cmd {
            sent.push(b[0]);
        }
    }
    assert!(
        timeout(Duration::from_millis(100), rx.wire.recv())
            .await
            .is_err()
    );
    finish(&app, id, "stop").await;
    timeout(Duration::from_secs(2), async {
        while sent.len() < 25 {
            if let crate::wire::Command::Audio(b) = rx.wire.recv().await.unwrap().cmd {
                sent.push(b[0]);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(sent, (0..25).collect::<Vec<u8>>());
    run.stop.cancel();
    worker.await.unwrap();
}

#[tokio::test]
async fn server_watchdog_resumes_output_without_another_stage_request() {
    let (_dir, app, clip) = studio();
    let (run, _rx) = live(&app);
    app.phase("starting", "");
    start_clip(&app, clip).await;
    gift(&app, "小明", "玫瑰", 2);
    let mut events = app.stage_tx.subscribe();
    lock(&app.screen).seen = Some(Instant::now() - LEASE);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let directory = crate::lock_directory(&app.dir).await.unwrap();
    let server = tokio::spawn(crate::serve(listener, app.clone(), port, directory));
    let release = timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(release["event"], "stage_release");
    assert_eq!(release["client"], CLIENT);
    assert!(lock(&app.screen).lease.is_empty());
    let event = events.recv().await.unwrap();
    assert_eq!(event["event"], "dance_state");
    assert!(event["dance"].is_null());
    let bgm = events.recv().await.unwrap();
    assert_eq!(bgm["bgm"]["paused_for_dance"], false);
    assert_eq!(bgm["media_version"], event["media_version"]);
    app.phase("live", "");
    assert_eq!(thanks(&app, &run).await, ["谢谢小明送的2个玫瑰！"]);
    app.quit.cancel();
    timeout(Duration::from_secs(4), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn invalid_import_and_active_clip_durations_never_reach_an_unchecked_deadline() {
    let probe = |secs: f64| {
        probe_duration(&json!({"streams":[{"width":640}],"format":{"duration":secs.to_string()}}))
    };
    assert_eq!(probe(86_400.0).unwrap(), 86_400.0);
    assert_eq!(clip_duration(86_400.0), Some(Duration::from_secs(86_400)));
    for secs in [-1.0, 0.0, f64::NAN, f64::INFINITY, 86_400.01, f64::MAX] {
        assert!(probe(secs).is_err());
        assert!(clip_duration(secs).is_none());
        let (_dir, app, id) = studio();
        let (run, _rx) = live(&app);
        let playing = start_clip(&app, id).await;
        if secs.is_finite() {
            receipt(&app, playing, CLIENT, "playing").await;
        }
        gift(&app, "小明", "花", 2);
        lock(&app.screen).dance.as_mut().unwrap().clip.duration = to_raw_value(&secs).unwrap();
        let mut events = app.stage_tx.subscribe();
        expire(&app, &mut Media::lock(&app), Instant::now());
        assert!(change(&mut events, false).is_null());
        assert_eq!(thanks(&app, &run).await, ["谢谢小明送的2个花！"]);
    }
}

#[tokio::test]
async fn legacy_duration_only_blocks_playing_the_selected_clip() -> Result<()> {
    let (_dir, app, good) = studio();
    let long = Uuid::new_v4();
    let unknown = Uuid::new_v4();
    let clips = json!([
        {"id":good,"title":"Dance","ext":"mp4","duration":12},
        {"id":long,"title":"Marathon","ext":"mp4","duration":25 * 3600},
        {"id":unknown,"title":"Unknown","ext":"mov","duration":null}
    ]);
    let index = app.dir.join("dances.json");
    config::write_json(&index, &clips)?;
    config::prepare_dir(&app.dir.join("dances"))?;
    let files: Vec<_> = catalog(&app)?
        .iter()
        .map(|clip| media_path(&app, clip))
        .collect();
    for path in &files {
        std::fs::File::create(path)?;
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}/api/dances", listener.local_addr()?);
    let server =
        tokio::spawn(axum::serve(listener, routes().with_state(app.clone())).into_future());
    let http = &app.http;
    assert_eq!(
        http.get(&url)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        clips
    );
    http.post(format!("{url}/{good}"))
        .send()
        .await?
        .error_for_status()?;
    let playing = lock(&app.screen).dance.as_ref().unwrap().id;
    for (id, title) in [(long, "Marathon"), (unknown, "Unknown")] {
        let response = http.post(format!("{url}/{id}")).send().await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.json::<Value>().await?["error"],
            format!("舞蹈《{title}》的时长无效，须大于 0 秒且不超过 24 小时")
        );
    }
    assert_eq!(lock(&app.screen).dance.as_ref().unwrap().id, playing);
    assert_eq!(
        http.delete(&url).send().await?.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(config::read_json::<Value>(&index)?, clips);
    http.delete(format!("{url}/{long}"))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(
        config::read_json::<Value>(&index)?,
        json!([clips[0], clips[2]])
    );
    assert!(!files[1].exists() && files[0].exists() && files[2].exists());
    http.post(format!("{url}/stop/{playing}"))
        .send()
        .await?
        .error_for_status()?;
    let cleared = http
        .delete(&url)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(cleared["removed"], 2);
    assert_eq!(config::read_json::<Value>(&index)?, json!([]));
    assert!(files.iter().all(|path| !path.exists()));
    server.abort();
    Ok(())
}

#[test]
fn catalog_preserves_duration_metadata_that_has_no_playable_numeric_value() -> Result<()> {
    let (_dir, app, id) = studio();
    let path = app.dir.join("dances.json");
    for raw in ["1e400", "-1", "0", "null", r#""NaN""#] {
        let original =
            format!(r#"[{{"id":"{id}","title":"Legacy","ext":"mov","duration":{raw}}}]"#);
        std::fs::write(&path, &original)?;
        let clips = catalog(&app)?;
        assert!(clips[0].playable_duration().is_none());
        assert_eq!(serde_json::to_string(&clips)?, original);
    }
    Ok(())
}

mod coordination;
