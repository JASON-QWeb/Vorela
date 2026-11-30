use super::*;
use crate::state::{Inner, StageSong};
use std::time::Duration;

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
    *app.voice_process.lock().await =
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
        while app.voice_process.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    app.quit.cancel();
    assert_eq!(request.await??.status().as_u16(), 503);
    assert_eq!(app.config().live_language, old);
    assert!(app.voice_process.lock().await.is_some());
    services::ModelService::Voice.stop(&app).await?;
    assert!(app.voice_process.lock().await.is_none());
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    server.abort();
    Ok(())
}
