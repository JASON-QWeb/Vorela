use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn polling_and_form_reads_pair_each_rule_with_its_committed_settings_revision() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let writer = tokio::spawn({
        let app = app.clone();
        let barrier = barrier.clone();
        async move {
            for seq in 1..=32 {
                let mut cfg = app.config();
                cfg.auto_thank_gifts = seq % 2 == 0;
                cfg.audience_mode = if cfg.auto_thank_gifts {
                    "review"
                } else {
                    "reply"
                }
                .into();
                barrier.wait().await;
                app.set_config(cfg);
                barrier.wait().await;
            }
        }
    });
    for _ in 1..=32 {
        barrier.wait().await;
        let poll = status(State(app.clone())).await;
        let form = settings(State(app.clone())).await.unwrap();
        barrier.wait().await;
        for (fields, revision) in [
            (&poll["live_controls"], &poll["settings_revision"]),
            (&form["settings"], &form["settings"]["revision"]),
        ] {
            assert_eq!(revision["boot"], app.boot_id);
            let enabled = revision["seq"].as_u64().unwrap() % 2 == 0;
            assert_eq!(fields["auto_thank_gifts"], enabled);
            assert_eq!(
                fields["audience_mode"],
                if enabled { "review" } else { "reply" }
            );
        }
    }
    writer.await?;
    Ok(())
}

#[tokio::test]
async fn start_checks_the_displayed_terms_inside_the_settings_gate() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let mut cfg = app.config();
    cfg.estimate_cny_per_minute = 51.248178375505404;
    app.set_config(cfg.clone());
    let confirmed = Bytes::from(serde_json::to_vec(
        &json!({"keep_events":true, "confirmed_terms":{
            "max_minutes":cfg.max_minutes, "estimate_cny_per_minute":cfg.estimate_cny_per_minute
        }}),
    )?);
    for change_rate in [true, false] {
        let gate = app.gate.lock().await;
        let request = session::start(&app, serde_json::from_slice(&confirmed)?);
        tokio::pin!(request);
        assert!(futures_util::poll!(&mut request).is_pending());
        let mut edited = cfg.clone();
        if change_rate {
            edited.estimate_cny_per_minute = cfg.estimate_cny_per_minute.next_up();
        } else {
            edited.max_minutes += 1;
        }
        app.set_config(edited);
        drop(gate);
        let error = request.await.unwrap_err().to_string();
        assert!(error.contains("连线时限或估算单价已更改"));
        assert!(lock(&app.run).is_none());
        assert!(!dir.path().join("open-session.json").exists());
        app.set_config(cfg.clone());
    }
    // Exercise the public route without an avatar, so accepted requests stop at local prerequisites.
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}/api/start", listener.local_addr()?);
    let service =
        tokio::spawn(axum::serve(listener, routes().with_state(app.clone())).into_future());
    let post = || app.http.post(&url);
    for request in [
        post()
            .header(header::CONTENT_TYPE, "application/json")
            .body(confirmed.clone()),
        post().json(&json!({"keep_events":true})),
        post().json(&json!({})),
        post(),
    ] {
        let response = request.send().await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error = response.json::<Value>().await?;
        assert!(matches!(
            error["error"].as_str(),
            Some("请先在设置中保存 Vidu 密钥" | "请上传自己的角色图或填写 avatar_id")
        ));
    }
    for terms in [
        Value::Null,
        json!({"max_minutes":5}),
        json!({"estimate_cny_per_minute":0}),
    ] {
        let res = post()
            .json(&json!({"confirmed_terms":terms}))
            .send()
            .await?;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    for request in [
        post().body(confirmed.clone()),
        post()
            .header(header::CONTENT_TYPE, "text/plain")
            .body(confirmed),
    ] {
        assert_eq!(
            request.send().await?.status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
    }
    service.abort();
    Ok(())
}

#[tokio::test]
async fn youtube_settings_and_status_version_the_selected_video_together() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let mut cfg = app.config();
    cfg.live_platform = "youtube".into();
    let server = TestApi::start(&app).await?;
    let replace = |settings: &Settings| {
        server
            .request(reqwest::Method::PUT, "/api/config")
            .bearer_auth(&app.tokens.admin)
            .json(settings)
            .send()
    };
    let mut previous = 0;
    for video in ["dQw4w9WgXcQ", "abcdefghijk", "", "dQw4w9WgXcQ"] {
        cfg.youtube_video = video.into();
        replace(&cfg).await?.error_for_status()?;
        let saved = settings(State(app.clone())).await.unwrap();
        let snapshot = status(State(app.clone())).await;
        let generation = saved["youtube_generation"].as_u64().unwrap();
        assert!(generation > previous);
        assert_eq!(snapshot["youtube_generation"], generation);
        assert_eq!(snapshot["collector_room_configured"], !video.is_empty());
        assert_eq!(snapshot["input"], "");
        previous = generation;
        if !video.is_empty() {
            lock(&app.view).input = "YouTube 已连接".into();
        }
    }
    cfg.bgm_volume = 72;
    replace(&cfg).await?.error_for_status()?;
    let snapshot = status(State(app)).await;
    assert_eq!(snapshot["youtube_generation"], previous);
    assert_eq!(snapshot["input"], "YouTube 已连接");
    Ok(())
}

#[tokio::test]
async fn status_preserves_large_settled_seconds_for_the_desk() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    lock(&app.view).metrics.billed_seconds = Some(u64::MAX);
    let snapshot = status(State(app)).await;
    assert_eq!(snapshot["metrics"]["billed_seconds"], u64::MAX);
    assert_eq!(
        snapshot["metrics"]["billed_seconds_exact"],
        u64::MAX.to_string()
    );
    Ok(())
}
