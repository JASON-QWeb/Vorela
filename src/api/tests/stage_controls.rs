use super::*;
use crate::{
    media::{Media, Part},
    session::Run,
    wire::Command,
};

async fn stage_control_server(
    app: &App,
) -> Result<(String, tokio::task::JoinHandle<std::io::Result<()>>)> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let router = crate::server::router(app.clone(), port);
    let server = tokio::spawn(axum::serve(listener, router).into_future());
    Ok((format!("http://127.0.0.1:{port}/api"), server))
}

fn heartbeat(app: &App) -> Result<Value> {
    let screen = lock(&app.screen);
    let q = serde_json::from_value(json!({
        "client":"caption-stage-client", "status":"playing", "claim":screen.lease.is_empty(),
        "lease_epoch":screen.lease_epoch, "claim_id":screen.claim_id,
    }))?;
    drop(screen);
    output::heartbeat(app, q)
}

#[tokio::test]
async fn rejected_settings_leave_caption_visibility_and_the_action_loop_intact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (base, server) = stage_control_server(&app).await?;
    let mut events = app.stage_tx.subscribe();
    for fields in [
        json!({"action_gap":1}),
        json!({"action_gap":301}),
        json!({"actions":[" "]}),
        json!({"actions":["x".repeat(501)]}),
    ] {
        let response = app
            .http
            .patch(format!("{base}/config"))
            .bearer_auth(&app.tokens.admin)
            .json(&fields)
            .send()
            .await?;
        assert!(response.status().is_client_error());
    }
    assert!(!dir.path().join("settings.json").exists());
    std::fs::create_dir(dir.path().join("settings.json"))?;
    let response = app
        .http
        .post(format!("{base}/live-controls"))
        .bearer_auth(&app.tokens.admin)
        .json(&json!({"subtitles":true}))
        .send()
        .await?;
    assert!(response.status().is_client_error());
    let cfg = app.config();
    assert!(cfg.actions.is_empty() && !cfg.subtitles);
    assert_eq!(cfg.action_gap, Settings::default().action_gap);
    assert!(events.try_recv().is_err());
    server.abort();
    Ok(())
}

#[tokio::test]
async fn live_caption_opt_in_and_stale_settings_edits_preserve_the_committed_preference()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (base, server) = stage_control_server(&app).await?;
    let live = |body: Value| {
        app.http
            .post(format!("{base}/live-controls"))
            .bearer_auth(&app.tokens.admin)
            .json(&body)
            .send()
    };
    let edit = |body: Value| {
        app.http
            .patch(format!("{base}/config"))
            .bearer_auth(&app.tokens.admin)
            .json(&body)
            .send()
    };
    let (run, _rx) = Run::new();
    *lock(&app.run) = Some(run);
    {
        let mut view = lock(&app.view);
        view.phase = "live".into();
        view.live_id = "session".into();
        view.set_subtitle("on air".into(), 60_000);
    }
    let mut events = app.stage_tx.subscribe();
    assert!(!app.config().subtitles);
    assert_eq!(heartbeat(&app)?["subtitle"], "");
    live(json!({"subtitles":true})).await?.error_for_status()?;
    let on = events.try_recv()?;
    assert_eq!(on["event"], "subtitle_state");
    assert_eq!(on["subtitle"], "on air");
    assert_eq!(heartbeat(&app)?["subtitle_until"], on["subtitle_until"]);
    live(json!({"subtitles":true})).await?.error_for_status()?;
    for invalid in [
        json!({"subtitles":"yes"}),
        json!({"subtitles":false,"actions":["a"]}),
    ] {
        assert!(live(invalid).await?.status().is_client_error());
    }
    assert!(events.try_recv().is_err());

    // Console B loaded the form when captions were on. Console A turns them off.
    live(json!({"subtitles":false})).await?.error_for_status()?;
    assert_eq!(events.try_recv()?["subtitle_until"], 0);
    assert!(
        edit(json!({"action_gap":3}))
            .await?
            .status()
            .is_client_error()
    );
    *lock(&app.run) = None;
    app.phase("ended", "");
    edit(json!({"actions":["wave","nod"], "action_gap":3}))
        .await?
        .error_for_status()?;
    assert_eq!(events.try_recv()?["event"], "bgm_state");
    assert!(events.try_recv().is_err());
    let saved: Settings = config::read_json(&app.dir.join("settings.json"))?;
    assert!(!saved.subtitles);
    assert_eq!(
        (saved.actions, saved.action_gap),
        (vec!["wave".to_owned(), "nod".to_owned()], 3)
    );
    let (a, b) = tokio::join!(
        live(json!({"subtitles":true})),
        edit(json!({"max_minutes":7}))
    );
    a?.error_for_status()?;
    b?.error_for_status()?;
    let saved: Settings = config::read_json(&app.dir.join("settings.json"))?;
    assert!(saved.subtitles && app.config().subtitles);
    assert_eq!(saved.max_minutes, 7);
    server.abort();
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn fresh_and_lagged_stage_subscriptions_expire_the_line_at_its_original_server_deadline()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    lock(&app.conf).subtitles = true;
    {
        let mut view = lock(&app.view);
        view.phase = "live".into();
        view.live_id = "session".into();
        view.set_subtitle("line".into(), 30_000);
    }
    let original = heartbeat(&app)?;
    assert_eq!(original["subtitle"], "line");
    let mut stalled = stage_events(State(app.clone()))
        .await
        .into_body()
        .into_data_stream();
    for _ in 0..4 {
        next_event(&mut stalled).await;
    }
    Media::lock(&app).changed(&[Part::Bgm]);
    tokio::time::advance(Duration::from_secs(3)).await;
    let current = heartbeat(&app)?;
    assert!(current["media_version"].as_u64() > original["media_version"].as_u64());
    assert_eq!(current["subtitle_until"], original["subtitle_until"]);
    assert!(current["subtitle_ttl_ms"].as_u64().unwrap() <= 27_000);
    let (snapshot, _) = stage_subscription(&app);
    assert_eq!(
        snapshot.back().unwrap()["subtitle_until"],
        original["subtitle_until"]
    );

    let mut buffered = stage_events(State(app.clone()))
        .await
        .into_body()
        .into_data_stream();
    tokio::time::advance(Duration::from_secs(27)).await;
    assert_eq!(
        heartbeat(&app)?["owner"],
        false,
        "the original lease expired"
    );
    let replacement = heartbeat(&app)?;
    assert_eq!(replacement["owner"], true);
    assert_eq!(replacement["subtitle"], "");
    overrun_stage(&app);
    let mut reconnected = stage_events(State(app.clone()))
        .await
        .into_body()
        .into_data_stream();
    for stream in [&mut stalled, &mut buffered, &mut reconnected] {
        for _ in 0..3 {
            next_event(stream).await;
        }
        let clear = next_event(stream).await;
        assert_eq!(clear["event"], "subtitle_state");
        assert_eq!(clear["subtitle"], "");
        assert_eq!(clear["subtitle_until"], 0);
        assert_eq!(clear["subtitle_ttl_ms"], 0);
    }
    Ok(())
}

#[tokio::test]
async fn reset_pose_queues_the_wire_signal_and_choreography_requires_configured_live_actions()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (base, server) = stage_control_server(&app).await?;
    let post = |path, body: Value| {
        app.http
            .post(format!("{base}/{path}"))
            .bearer_auth(&app.tokens.admin)
            .json(&body)
            .send()
    };
    let reset = || post("command", json!({"kind":"reset"}));
    let toggle = |on| post("choreo", json!({"on":on}));
    assert!(reset().await?.status().is_client_error());
    assert!(toggle(true).await?.status().is_client_error());
    let (run, rx) = Run::new();
    *lock(&app.run) = Some(run.clone());
    app.phase("live", "");
    assert!(toggle(true).await?.status().is_client_error());
    assert_eq!(status(State(app.clone())).await["choreo_available"], false);
    reset().await?.error_for_status()?;
    let packet = rx.wire.try_recv()?;
    assert!(matches!(packet.cmd, Command::Signal(15, payload) if payload == json!({})));
    assert_eq!(app.snapshot().events.back().unwrap().text, "请求姿态复位");
    lock(&app.conf).actions.push("wave".into());
    for on in [true, true, false] {
        toggle(on).await?.error_for_status()?;
        let state = status(State(app.clone())).await;
        assert_eq!(state["choreo_available"], true);
        assert_eq!(state["choreo"], on);
        assert_eq!(*run.choreo.borrow(), on);
    }
    server.abort();
    Ok(())
}
