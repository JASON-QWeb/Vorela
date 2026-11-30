use super::*;
use crate::{
    media::{Media, Part},
    session::Run,
    wire::Command,
};
use reqwest::Method;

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

fn admin(app: &App, base: &str, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
    app.http
        .request(method, format!("{base}/{path}"))
        .bearer_auth(&app.tokens.admin)
}

#[tokio::test]
async fn full_replacements_reject_stale_snapshots_and_accept_fresh_and_legacy_settings()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (base, server) = stage_control_server(&app).await?;
    let get = || async {
        admin(&app, &base, Method::GET, "config")
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    let put = |cfg: &Value| admin(&app, &base, Method::PUT, "config").json(cfg).send();
    let live = |on| {
        admin(&app, &base, Method::POST, "live-controls")
            .json(&json!({"subtitles":on}))
            .send()
    };

    live(true).await?.error_for_status()?;
    let mut stale = get().await?["settings"].take();
    assert!(stale["revision"]["seq"].is_u64());
    stale["action_gap"] = 19.into();
    live(false).await?.error_for_status()?;
    assert_eq!(put(&stale).await?.status(), StatusCode::CONFLICT);
    assert!(!app.config().subtitles);
    assert_ne!(app.config().action_gap, 19);

    let mut fresh = get().await?["settings"].take();
    fresh["subtitles"] = true.into();
    fresh["action_gap"] = 19.into();
    put(&fresh).await?.error_for_status()?;
    let persisted: Value = config::read_json(&dir.path().join("settings.json"))?;
    assert_eq!(persisted, json!(app.config()));
    assert!(persisted.get("revision").is_none() && persisted.get("subtitle_revision").is_none());
    assert!(app.config().subtitles);
    assert_eq!(app.config().action_gap, 19);
    let mut explicit = persisted;
    explicit["subtitles"] = false.into();
    put(&explicit).await?.error_for_status()?;
    assert!(!app.config().subtitles);
    explicit["unknown_field"] = true.into();
    assert_eq!(
        put(&explicit).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn an_acknowledged_off_fences_replays_even_when_on_never_reached_the_server() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (base, server) = stage_control_server(&app).await?;
    let live = |body: &Value| {
        admin(&app, &base, Method::POST, "live-controls")
            .json(body)
            .send()
    };
    for delivered in [true, false] {
        let snapshot: Value = admin(&app, &base, Method::GET, "config")
            .send()
            .await?
            .json()
            .await?;
        let on = json!({"subtitles":true,"edit_id":uuid::Uuid::new_v4(),"subtitle_revision":snapshot["subtitle_revision"]});
        admin(&app, &base, Method::POST, "audio-live")
            .json(&json!({"bgm_volume":30}))
            .send()
            .await?
            .error_for_status()?;
        if delivered {
            let ack: Value = live(&on).await?.error_for_status()?.json().await?;
            assert_eq!(ack["subtitle_revision"]["edit"], on["edit_id"]);
        }
        let current = status(State(app.clone())).await;
        let off = json!({"subtitles":false,"subtitle_revision":current["subtitle_revision"]});
        let ack: Value = live(&off).await?.error_for_status()?.json().await?;
        let replay = live(&on).await?;
        assert_eq!(replay.status(), StatusCode::CONFLICT);
        let conflict: Value = replay.json().await?;
        assert_eq!(conflict["subtitle_revision"], ack["subtitle_revision"]);
        assert_eq!(conflict["subtitles"], false);
        assert!(!app.config().subtitles);
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn a_restart_invalidates_both_kinds_of_revision_even_at_the_same_counter() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = Inner::new(dir.path().into())?;
    let (base, server) = stage_control_server(&first).await?;
    let old: Value = admin(&first, &base, Method::GET, "config")
        .send()
        .await?
        .json()
        .await?;
    server.abort();
    let app = Inner::new(dir.path().into())?;
    let (base, server) = stage_control_server(&app).await?;
    let put = admin(&app, &base, Method::PUT, "config")
        .json(&old["settings"])
        .send()
        .await?;
    assert_eq!(put.status(), StatusCode::CONFLICT);
    let on = json!({"subtitles":true,"subtitle_revision":old["subtitle_revision"]});
    let replay = admin(&app, &base, Method::POST, "live-controls")
        .json(&on)
        .send()
        .await?;
    assert_eq!(replay.status(), StatusCode::CONFLICT);
    assert!(!app.config().subtitles);
    assert!(!dir.path().join("settings.json").exists());
    server.abort();
    Ok(())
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
async fn caption_publication_survives_snapshots_and_changes_on_republish_or_restart() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let room = || -> Result<App> {
        let app = Inner::new(dir.path().into())?;
        lock(&app.conf).subtitles = true;
        {
            let mut view = lock(&app.view);
            view.phase = "live".into();
            view.live_id = "room".into();
        }
        Ok(app)
    };
    let publish = |app: &App, text: &str, ms| {
        let mut media = Media::lock(app);
        lock(&app.view).set_subtitle(text.into(), ms);
        media.changed(&[Part::Subtitle]);
    };

    let app = room()?;
    publish(&app, "same words", 2100);
    let first = heartbeat(&app)?;
    let first_id = first["subtitle_id"].as_str().expect("published caption ID");
    assert_eq!(first["subtitle_deadline_ms"], 2100);
    assert_eq!(status(State(app.clone())).await["subtitle_id"], first_id);
    let mut events = stage_events(State(app.clone()))
        .await
        .into_body()
        .into_data_stream();
    for _ in 0..3 {
        next_event(&mut events).await;
    }
    assert_eq!(next_event(&mut events).await["subtitle_id"], first_id);

    Media::lock(&app).changed(&[Part::Bgm]);
    assert_eq!(next_event(&mut events).await["event"], "bgm_state");
    let updated = heartbeat(&app)?;
    assert!(updated["media_version"].as_u64() > first["media_version"].as_u64());
    assert_eq!(updated["subtitle_id"], first_id);

    tokio::time::advance(Duration::from_millis(1400)).await;
    publish(&app, "", 0);
    let clear = next_event(&mut events).await;
    assert_eq!(clear["event"], "subtitle_state");
    assert_eq!(clear["subtitle"], "");
    assert!(clear["subtitle_id"].is_null());
    publish(&app, "same words", 700);
    let second = next_event(&mut events).await;
    let second_id = second["subtitle_id"]
        .as_str()
        .expect("republished caption ID");
    assert_ne!(second_id, first_id);
    assert_eq!(second["subtitle"], first["subtitle"]);
    assert_eq!(
        second["subtitle_deadline_ms"],
        first["subtitle_deadline_ms"]
    );
    assert_eq!(second["subtitle_ttl_ms"], 700);
    assert_eq!(heartbeat(&app)?["subtitle_id"], second_id);
    assert_eq!(
        stage_subscription(&app).0.back().unwrap()["subtitle_id"],
        second_id
    );

    drop(events);
    drop(app);
    let restarted = room()?;
    publish(&restarted, "same words", 2100);
    let after = heartbeat(&restarted)?;
    assert_ne!(after["boot_id"], first["boot_id"]);
    assert_eq!(after["subtitle_deadline_ms"], first["subtitle_deadline_ms"]);
    let after_id = after["subtitle_id"]
        .as_str()
        .expect("new instance caption ID");
    assert!(after_id != first_id && after_id != second_id);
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
    assert_eq!(
        current["subtitle_deadline_ms"],
        original["subtitle_deadline_ms"]
    );
    assert_eq!(
        current["server_time_ms"].as_u64().unwrap() - original["server_time_ms"].as_u64().unwrap(),
        3000
    );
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
        assert!(clear["subtitle_deadline_ms"].is_null());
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
