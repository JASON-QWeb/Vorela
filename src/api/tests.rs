use super::{live_controls::audio_live, *};
use crate::state::{Inner, StageSong};
use std::time::Duration;

mod model_services;
mod session_status;
mod stage_controls;

struct TestApi {
    base: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl TestApi {
    async fn start(app: &App) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let router = crate::server::router(app.clone(), port);
        let server = tokio::spawn(axum::serve(listener, router).into_future());
        Ok(Self {
            base: format!("http://127.0.0.1:{port}"),
            client: reqwest::Client::builder().no_proxy().build()?,
            server,
        })
    }
    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client.request(method, format!("{}{path}", self.base))
    }
}

impl Drop for TestApi {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[tokio::test]
async fn avatar_io_preserves_image_bytes_and_respects_directory_handoff() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let image = Bytes::from_static(include_bytes!("../../web/mark.png"));
    let get = || avatar(State(app.clone()));
    assert_eq!(get().await.unwrap().status(), StatusCode::NOT_FOUND);
    std::fs::File::create(dir.path().join("avatar.image"))?.set_len(8 * 1024 * 1024 + 1)?;
    assert!(get().await.is_err());
    assert!(vidu::create_body(&app, &app.config()).await.is_err());
    let _ = upload(State(app.clone()), image.clone()).await.unwrap();
    let response = get().await.unwrap();
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        axum::body::to_bytes(response.into_body(), image.len()).await?,
        image
    );
    let delete = || remove(State(app.clone()));
    let _ = delete().await.unwrap();
    let _ = delete().await.unwrap();
    assert_eq!(get().await.unwrap().status(), StatusCode::NOT_FOUND);
    let _ = upload(State(app.clone()), image).await.unwrap();
    let gate = app.gate.lock().await;
    let queued = delete();
    tokio::pin!(queued);
    assert!(futures_util::poll!(&mut queued).is_pending());
    app.quit.cancel();
    drop(gate);
    assert!(queued.await.is_err());
    assert!(dir.path().join("avatar.image").is_file());
    Ok(())
}

#[tokio::test]
async fn status_tracks_events_including_repeated_clears() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let state = || status(State(app.clone()));
    assert_eq!(state().await["events_seq"], 0);
    for i in 1..=125 {
        app.event("log", i.to_string());
    }
    let v = state().await;
    assert_eq!(v["events_seq"], 125);
    assert_eq!(v["events"].as_array().unwrap().len(), 120);
    for seq in [126, 127] {
        let _ = events_clear(State(app.clone())).await.unwrap();
        let v = state().await;
        assert_eq!(v["events_seq"], seq);
        assert_eq!(v["events"], json!([]));
    }
    Ok(())
}

#[tokio::test]
async fn manual_replies_queue_the_optional_viewer_and_count_unicode_code_points() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let server =
        tokio::spawn(axum::serve(listener, crate::server::router(app.clone(), port)).into_future());
    let client = reqwest::Client::builder().no_proxy().build()?;
    let send = |body: Value| {
        client
            .post(format!("http://127.0.0.1:{port}/api/command"))
            .bearer_auth(&app.tokens.admin)
            .json(&body)
            .send()
    };
    let (run, _rx) = session::Run::new();
    *lock(&app.run) = Some(run.clone());
    app.phase("live", "ready");
    let line = "😀".repeat(600);
    let long_name = "🌸".repeat(80);
    for (lang, name, expected) in [
        ("zh", None, None),
        ("zh", Some("   "), None),
        ("zh", Some(" 小青 "), Some("小青")),
        ("zh", Some("Alice"), None),
        ("en", Some("Alice"), Some("Alice")),
        ("en", Some(long_name.as_str()), Some(long_name.as_str())),
    ] {
        lock(&app.conf).live_language = lang.into();
        let mut body = json!({"kind":"reply", "text":line});
        if let Some(name) = name {
            body["viewer"] = json!(name);
        }
        send(body).await?.error_for_status()?;
        let Job::Reply(chat) = run.offers.pop(&app, false).unwrap().job else {
            panic!("expected an operator reply");
        };
        assert_eq!(chat.text, line);
        assert_eq!(chat.viewer.as_deref(), expected);
        assert!(chat.viewer_id.is_none());
    }
    for invalid in [
        json!({"kind":"reply","text":"hello","viewer":"🌸".repeat(81)}),
        json!({"kind":"reply","text":"😀".repeat(601)}),
    ] {
        assert_eq!(send(invalid).await?.status(), StatusCode::BAD_REQUEST);
    }
    assert!(run.offers.pop(&app, false).is_none());
    server.abort();
    Ok(())
}

#[tokio::test]
async fn reply_preview_passes_the_validated_draft_and_viewer_to_the_model() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let origin = format!("http://127.0.0.1:{port}");
    lock(&app.conf).llm_endpoint = format!("{origin}/model");
    let (tx, mut prompts) = tokio::sync::mpsc::unbounded_channel();
    let router = crate::server::router(app.clone(), port).route(
        "/model",
        post(move |Json(body): Json<Value>| {
            let message = body["messages"].as_array().unwrap().last().unwrap();
            tx.send(message.clone()).unwrap();
            // A skip reaches the real generation path without requiring a voice service.
            async {
                let reply =
                    json!({"choices":[{"delta":{"content":"SKIP"},"finish_reason":"stop"}]});
                format!("data: {reply}\n\n")
            }
        }),
    );
    let server = tokio::spawn(axum::serve(listener, router).into_future());
    let client = reqwest::Client::builder().no_proxy().build()?;
    let preview = |body: Value| {
        client
            .post(format!("{origin}/api/preview/reply"))
            .bearer_auth(&app.tokens.admin)
            .json(&body)
            .send()
    };
    let line = "🎵".repeat(600);
    for (viewer, expected) in [
        (Some(" 小雨 "), format!("观众「小雨」说：{line}")),
        (Some("Alice"), line.clone()),
        (None, line.clone()),
    ] {
        let mut draft = json!({"text": format!(" {line} ")});
        if let Some(name) = viewer {
            draft["viewer"] = json!(name);
        }
        let body: Value = preview(draft).await?.json().await?;
        assert_eq!(body["error"], "按 QA 规则该问题无需回复");
        assert_eq!(
            prompts.try_recv()?,
            json!({"role":"user","content":expected})
        );
    }
    for invalid in [
        json!({"text":"🎵".repeat(601)}),
        json!({"text":"你好","viewer":"🌸".repeat(81)}),
    ] {
        assert_eq!(preview(invalid).await?.status(), StatusCode::BAD_REQUEST);
    }
    assert!(prompts.try_recv().is_err());
    server.abort();
    Ok(())
}

#[tokio::test]
async fn remembering_an_obs_port_publishes_the_saved_settings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let mut changes = app.config_changed.subscribe();
    let obs = Obs {
        port: 4460,
        password: String::new(),
    };
    obs.remember(&app).await?;
    tokio::time::timeout(Duration::from_millis(250), changes.changed()).await??;
    assert_eq!(app.config().obs_port, obs.port);
    obs.remember(&app).await?;
    assert!(!changes.has_changed()?);
    Ok(())
}

#[tokio::test]
async fn composer_routes_count_unicode_codepoints_before_requesting_playback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let mut config = app.config();
    config.tts_endpoint.clear();
    config.llm_endpoint.clear();
    app.set_config(config);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server =
        tokio::spawn(axum::serve(listener, routes().with_state(app.clone())).into_future());
    for (path, kind, limit, next_error) in [
        ("/api/command", "say", 600, "请先建立数字人连线"),
        ("/api/command", "reply", 600, "请先建立数字人连线"),
        ("/api/command", "action", 500, "请先建立数字人连线"),
        ("/api/preview", "", 600, "无法连接语音服务"),
        (
            "/api/preview/reply",
            "",
            600,
            "请在设置中填写语言模型接口与模型名",
        ),
        ("/api/soundcheck", "", 600, "请先打开独立舞台"),
    ] {
        for count in [limit, limit + 1] {
            let mut body = json!({"text": format!("\u{85}{}\n", "🎵".repeat(count))});
            if !kind.is_empty() {
                body["kind"] = json!(kind);
            }
            let result: Value = app
                .http
                .post(format!("{base}{path}"))
                .json(&body)
                .send()
                .await?
                .json()
                .await?;
            let error = result["error"]
                .as_str()
                .context("expected validation or playback error")?;
            let length_error = format!("请输入 1 至 {limit} 字");
            let expected = if count == limit {
                next_error
            } else {
                &length_error
            };
            assert!(
                error.starts_with(expected),
                "{path} {kind} {count}: {error}"
            );
        }
    }
    server.abort();
    Ok(())
}

#[test]
fn composer_trims_unicode_white_space_before_counting() -> Result<()> {
    let cases: Vec<(String, String)> = serde_json::from_str(include_str!(
        "../../tests/fixtures/composer-whitespace.json"
    ))?;
    for (raw, expected) in cases {
        if expected.is_empty() {
            assert!(text(&raw, SPEECH_LIMIT).is_err());
        } else {
            assert_eq!(text(&raw, expected.chars().count())?, expected);
        }
    }
    Ok(())
}

fn frame_headers(claim: uuid::Uuid) -> axum::http::HeaderMap {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-stage-claim-id", claim.to_string().parse().unwrap());
    headers
}

async fn check_monitor_source(app: &App, source: &str, seq: u64) {
    let state = status(State(app.clone())).await;
    let response = monitor(State(app.clone())).await;
    assert_eq!(state["monitor_source"], source);
    assert_eq!(state["monitor_seq"], seq);
    assert_eq!(response.headers()["x-monitor-source"], source);
    if seq == 0 {
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(!response.headers().contains_key("x-monitor-seq"));
    } else {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-monitor-seq"], seq.to_string());
    }
}

#[tokio::test]
async fn monitor_sequences_belong_to_accepted_unexpired_frames() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    lock(&app.view).live_id = "live".into();
    let claim = uuid::Uuid::new_v4();
    {
        let mut sc = lock(&app.screen);
        sc.lease = "stage".into();
        sc.claim_id = Some(claim);
        sc.seen = Some(tokio::time::Instant::now());
        sc.rtc = Some(serde_json::from_value(
            json!({"app_id":"1","channel_id":"c","user_id":"u","token":""}),
        )?);
    }
    let state = || status(State(app.clone()));
    let send = |owner: &str| {
        frame(
            State(app.clone()),
            Path((owner.into(), "live".into())),
            frame_headers(claim),
            Bytes::from_static(&[255, 216, 255, 0]),
        )
    };
    assert_eq!(state().await["monitor_seq"], 0);
    assert!(send("wrong").await.is_err());
    assert_eq!(state().await["monitor_seq"], 0);
    for seq in [1, 2] {
        let _ = send("stage").await.unwrap();
        assert_eq!(state().await["monitor_seq"], seq);
        let response = monitor(State(app.clone())).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-monitor-seq"], seq.to_string());
    }
    lock(&app.screen).poster.as_mut().unwrap().at -= Duration::from_millis(6500);
    assert_eq!(state().await["monitor_seq"], 0);
    assert_eq!(
        monitor(State(app.clone())).await.status(),
        StatusCode::NO_CONTENT
    );
    let _ = send("stage").await.unwrap();
    assert_eq!(state().await["monitor_seq"], 3);
    lock(&app.view).live_id = "next-session".into();
    check_monitor_source(&app, &format!("rtc/{claim}/next-session"), 0).await;
    lock(&app.screen).release_lease();
    assert_eq!(state().await["monitor_seq"], 0);
    assert!(state().await["monitor_source"].is_null());
    assert_eq!(lock(&app.screen).monitor_seq, 3);
    Ok(())
}

#[tokio::test]
async fn dance_and_rtc_monitors_report_the_sequence_of_the_displayed_poster() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let clip = uuid::Uuid::new_v4();
    config::write_json(
        &app.dir.join("dances.json"),
        &json!([{"id":clip,"ext":"mp4","title":"Clip","duration":30}]),
    )?;
    lock(&app.view).live_id = "live".into();
    let claim = uuid::Uuid::new_v4();
    {
        let mut s = lock(&app.screen);
        s.lease = "stage".into();
        s.claim_id = Some(claim);
        s.seen = Some(tokio::time::Instant::now());
        s.rtc = Some(serde_json::from_value(
            json!({"app_id":"1","channel_id":"c","user_id":"u","token":""}),
        )?);
    }
    let send = |id: &str| {
        frame(
            State(app.clone()),
            Path(("stage".into(), id.into())),
            frame_headers(claim),
            Bytes::from_static(&[255, 216, 255]),
        )
    };
    let _ = send("live").await.unwrap();
    check_monitor_source(&app, &format!("rtc/{claim}/live"), 1).await;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let address = listener.local_addr()?;
    let server =
        tokio::spawn(axum::serve(listener, routes().with_state(app.clone())).into_future());
    app.http
        .post(format!("http://{address}/api/dances/{clip}"))
        .send()
        .await?
        .error_for_status()?;
    let id = lock(&app.screen).dance.as_ref().unwrap().id;
    check_monitor_source(&app, &format!("dance/{claim}/{id}"), 0).await;
    let _ = send(&id.to_string()).await.unwrap();
    let _ = send("live").await.unwrap();
    check_monitor_source(&app, &format!("dance/{claim}/{id}"), 2).await;
    app.http
        .post(format!("http://{address}/api/dances/stop/{id}"))
        .send()
        .await?
        .error_for_status()?;
    check_monitor_source(&app, &format!("rtc/{claim}/live"), 3).await;
    assert!(send(&id.to_string()).await.is_err());
    assert_eq!(lock(&app.screen).monitor_seq, 3);
    app.http
        .post(format!("http://{address}/api/dances/{clip}"))
        .send()
        .await?
        .error_for_status()?;
    let next_id = lock(&app.screen).dance.as_ref().unwrap().id;
    assert_ne!(id, next_id);
    check_monitor_source(&app, &format!("dance/{claim}/{next_id}"), 0).await;
    let _ = send(&next_id.to_string()).await.unwrap();
    check_monitor_source(&app, &format!("dance/{claim}/{next_id}"), 4).await;
    server.abort();
    Ok(())
}

#[tokio::test]
async fn a_reacquired_lease_rejects_late_frame_puts_from_the_same_client() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let client = "owning-stage-client";
    lock(&app.view).live_id = "live".into();
    lock(&app.screen).rtc = Some(serde_json::from_value(
        json!({"app_id":"1","channel_id":"c","user_id":"u","token":""}),
    )?);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let server =
        tokio::spawn(axum::serve(listener, crate::server::router(app.clone(), port)).into_future());
    let heartbeat = |id, epoch, status: &str| {
        output::heartbeat(
            &app,
            serde_json::from_value(
                json!({"client":client,"status":status,"claim":status=="standby","lease_epoch":epoch,"claim_id":id}),
            )?,
        )
    };
    let put = |claim: Option<uuid::Uuid>| {
        let request = app
            .http
            .put(format!("http://127.0.0.1:{port}/api/frame/{client}/live"))
            .bearer_auth(&app.tokens.stage)
            .body(vec![255, 216, 255]);
        match claim {
            Some(id) => request.headers(frame_headers(id)),
            None => request,
        }
        .send()
    };
    let old = uuid::Uuid::new_v4();
    let new = uuid::Uuid::new_v4();
    assert_eq!(heartbeat(old, 0, "standby")?["owner"], true);
    put(Some(old)).await?.error_for_status()?;
    check_monitor_source(&app, &format!("rtc/{old}/live"), 1).await;
    heartbeat(old, 1, "released")?;
    assert_eq!(heartbeat(new, 2, "standby")?["owner"], true);
    check_monitor_source(&app, &format!("rtc/{new}/live"), 0).await;
    for claim in [None, Some(old)] {
        assert!(put(claim).await?.status().is_client_error());
        assert!(lock(&app.screen).monitor("live").1.is_none());
        assert_eq!(lock(&app.screen).monitor_seq, 1);
    }
    put(Some(new)).await?.error_for_status()?;
    check_monitor_source(&app, &format!("rtc/{new}/live"), 2).await;
    lock(&app.screen).seen = Some(tokio::time::Instant::now() - crate::dance::LEASE);
    assert!(put(Some(new)).await?.status().is_client_error());
    assert_eq!(lock(&app.screen).monitor_seq, 2);
    let expired = status(State(app.clone())).await;
    assert_eq!(expired["monitor_seq"], 0);
    assert!(expired["monitor_source"].is_null());
    server.abort();
    Ok(())
}

async fn next_event(events: &mut axum::body::BodyDataStream) -> Value {
    let bytes = tokio::time::timeout(Duration::from_secs(2), events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let data = std::str::from_utf8(&bytes).unwrap();
    serde_json::from_str(
        data.strip_prefix("data: ")
            .unwrap()
            .strip_suffix("\n\n")
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn an_open_stage_stream_finishes_when_the_studio_quits() {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().to_owned()).unwrap();
    let response = stage_events(State(app.clone())).await;
    let mut events = response.into_body().into_data_stream();
    assert!(events.next().await.unwrap().is_ok());
    app.quit.cancel();
    let end = tokio::time::timeout(Duration::from_secs(2), events.next()).await;
    assert!(end.unwrap().is_none());
}

fn overrun_stage(app: &App) {
    let mut media = crate::media::Media::lock(app);
    for _ in 0..200 {
        media.changed(&[crate::media::Part::Song]);
    }
}

#[tokio::test]
async fn stage_recovers_current_media_and_discards_stale_deltas_after_lag() {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().into()).unwrap();
    lock(&app.screen).song = Some(StageSong {
        prepared_version: 0,
        playback_id: "performance".into(),
        track_id: "track".into(),
        title: "Title".into(),
        state: "prepare".into(),
        started_at: None,
        volume: 0.75,
    });
    let mut events = stage_events(State(app.clone()))
        .await
        .into_body()
        .into_data_stream();
    assert_eq!(next_event(&mut events).await["event"], "bgm_state");
    assert_eq!(
        next_event(&mut events).await,
        json!({"event":"dance_state","dance":null,"media_version":0,"boot_id":app.boot_id,
            "stage_client":"","lease_epoch":0,"lease_start_epoch":0})
    );
    let prepare = next_event(&mut events).await;
    assert_eq!(prepare["event"], "song_prepare");
    assert_eq!(prepare["playback_id"], "performance");
    assert_eq!(prepare["elapsed_ms"], 0);
    assert_eq!(next_event(&mut events).await["event"], "subtitle_state");

    {
        let mut s = lock(&app.screen);
        let song = s.song.as_mut().unwrap();
        song.state = "play".into();
        song.started_at = Some(tokio::time::Instant::now() - Duration::from_secs(4));
    }
    lock(&app.view).singing = true;
    overrun_stage(&app);
    let bgm = next_event(&mut events).await;
    assert_eq!(bgm["media_version"], 200);
    assert_eq!(bgm["event"], "bgm_state");
    assert_eq!(bgm["bgm"]["paused_for_song"], true);
    assert_eq!(next_event(&mut events).await["event"], "dance_state");
    let play = next_event(&mut events).await;
    assert_eq!(play["event"], "song_play");
    assert_eq!(play["media_version"], bgm["media_version"]);
    assert_eq!(play["boot_id"], app.boot_id);
    assert_eq!(play["track_id"], "track");
    assert_eq!(play["volume"], 0.75);
    assert!(play["elapsed_ms"].as_u64().unwrap() >= 4000);
    assert_eq!(next_event(&mut events).await["event"], "subtitle_state");
    let _ = audio_live(
        State(app.clone()),
        Json(serde_json::from_value(json!({"song_volume":50})).unwrap()),
    )
    .await
    .unwrap();
    let updated = next_event(&mut events).await;
    assert_eq!(updated["event"], "song_play");
    assert_eq!(updated["volume"], 0.5);
    assert_eq!(updated["media_version"], 201);
    assert_eq!(next_event(&mut events).await["media_version"], 201);
    let heartbeat = crate::output::heartbeat(
        &app,
        serde_json::from_value(
            json!({"client":"owning-stage-client","status":"standby","claim":true,"lease_epoch":0}),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(heartbeat["song"]["volume"], 0.5);
    assert_eq!(heartbeat["media_version"], 202);

    lock(&app.screen).song = None;
    lock(&app.view).singing = false;
    overrun_stage(&app);
    assert_eq!(
        next_event(&mut events).await["bgm"]["paused_for_song"],
        false
    );
    assert_eq!(next_event(&mut events).await["event"], "dance_state");
    assert_eq!(next_event(&mut events).await["event"], "song_stop");
}

#[tokio::test]
async fn concurrent_audio_patches_wait_for_the_gate_and_merge_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().into()).unwrap();
    let gate = app.gate.lock().await;
    let patch = |v| audio_live(State(app.clone()), Json(serde_json::from_value(v).unwrap()));
    let volume = patch(json!({"song_volume":64, "bgm_volume":17}));
    let offset = patch(json!({"song_sync_offset_ms":1234}));
    tokio::pin!(volume, offset);
    assert!(futures_util::poll!(&mut volume).is_pending());
    assert!(futures_util::poll!(&mut offset).is_pending());
    let mut cfg = app.config();
    cfg.obs_port = 4456;
    config::write_json(&dir.path().join("settings.json"), &cfg).unwrap();
    *lock(&app.conf) = cfg;
    drop(gate);

    let (a, b) = tokio::join!(volume, offset);
    assert!(a.is_ok() && b.is_ok());
    let disk: Settings = config::read_json(&dir.path().join("settings.json")).unwrap();
    for cfg in [app.config(), disk] {
        assert_eq!(
            (
                cfg.song_volume,
                cfg.bgm_volume,
                cfg.song_sync_offset_ms,
                cfg.obs_port
            ),
            (64, 17, 1234, 4456)
        );
    }
}

async fn bgm_receipt(app: &App, payload: Value) -> Value {
    stage_bgm_next(
        State(app.clone()),
        Json(serde_json::from_value(payload).unwrap()),
    )
    .await
    .unwrap()
    .0
}

#[tokio::test]
async fn bgm_advance_matches_the_selected_track_revision_and_owner() {
    let owner = "owning-stage-client";
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().into()).unwrap();
    let tracks = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()];
    config::write_json(
        &app.dir.join("bgm.json"),
        &tracks.map(|id| {
            json!({
                "id":id,"title":"BGM","duration_ms":2000,"source_ext":"wav"
            })
        }),
    )
    .unwrap();
    {
        let mut s = lock(&app.screen);
        s.lease = owner.into();
        s.seen = Some(tokio::time::Instant::now());
        s.bgm_enabled = true;
        s.bgm_revision = 17;
        s.bgm_index = 1;
    }
    let missing = json!({"client":owner,"revision":17});
    assert_eq!(bgm_receipt(&app, missing).await["ok"], false);
    assert_eq!(lock(&app.screen).bgm_revision, 17);
    for (rev, id, failed) in [
        (16, tracks[1], None),
        (17, tracks[0], None),
        (17, tracks[1], Some(tracks[0])),
    ] {
        let invalid = json!({"client":owner,"revision":rev,"track_id":id,"failed":failed});
        assert_eq!(bgm_receipt(&app, invalid).await["ok"], false);
        assert_eq!(lock(&app.screen).bgm_index, 1);
    }
    let receipt =
        |epoch| json!({"client":owner,"revision":17,"track_id":tracks[1],"lease_epoch":epoch});
    for report in [
        json!({"client":owner,"status":"released","lease_epoch":0}),
        json!({"client":owner,"status":"standby","lease_epoch":1,"claim":true}),
    ] {
        crate::output::heartbeat(&app, serde_json::from_value(report).unwrap()).unwrap();
    }
    assert_eq!(bgm_receipt(&app, receipt(0)).await["ok"], false);
    for _ in 0..33 {
        let revoke = json!({"client":"second-stage-client","status":"released","lease_epoch":2,
            "claim_id":uuid::Uuid::new_v4()});
        crate::output::heartbeat(&app, serde_json::from_value(revoke).unwrap()).unwrap();
    }
    let result = bgm_receipt(&app, receipt(2)).await;
    assert_eq!(result["bgm"]["track_id"], tracks[0].to_string());
    assert_eq!(result["media_version"], 3);
    assert_eq!(result["lease_start_epoch"], 2);
    assert_eq!(result["lease_epoch"], 3);
    assert_eq!(lock(&app.screen).bgm_revision, 18);
}

#[tokio::test]
async fn audience_http_payload_is_bounded_before_deserialization() {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().into()).unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let service =
        tokio::spawn(axum::serve(listener, routes().with_state(app.clone())).into_future());
    for path in ["ingest", "simulate"] {
        let response = app.http.post(format!("http://{address}/api/{path}"))
            .json(&json!({"viewer_id":"x".repeat(17 * 1024),"id":"evt","author":"viewer","text":"hello"}))
            .send().await.unwrap();
        assert_eq!(response.status().as_u16(), 413);
    }
    assert!(lock(&app.seen).is_empty());
    service.abort();
}

#[tokio::test]
async fn cancelling_a_model_stop_request_leaves_the_process_owned_until_shutdown() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let mut command = tokio::process::Command::new("/bin/sh");
    command.current_dir(dir.path()).args([
        "-c",
        r#"trap '' TERM; /bin/sleep 60 & echo $! > child; wait"#,
    ]);
    *app.voice_service.process.lock().await =
        Some(crate::process_group::ProcessGroup::spawn(&mut command)?);
    let pid = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(pid) = std::fs::read_to_string(dir.path().join("child"))
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
            {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let server =
        tokio::spawn(axum::serve(listener, crate::server::router(app.clone(), port)).into_future());
    let mut cfg = app.config();
    let old = cfg.live_language.clone();
    cfg.live_language = if old == "zh" { "en" } else { "zh" }.into();
    let request = tokio::spawn(
        app.http
            .put(format!("http://127.0.0.1:{port}/api/config"))
            .bearer_auth(&app.tokens.admin)
            .json(&cfg)
            .send(),
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while app.voice_service.process.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    app.quit.cancel();
    assert_eq!(request.await??.status().as_u16(), 503);
    assert_eq!(app.config().live_language, old);
    assert!(app.voice_service.process.lock().await.is_some());
    services::ModelService::Voice.stop(&app).await?;
    assert!(app.voice_service.process.lock().await.is_none());
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    server.abort();
    Ok(())
}
