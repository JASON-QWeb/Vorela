use super::*;
use crate::state::Inner;

#[test]
fn session_start_preserves_or_advances_the_event_sequence() -> Result<()> {
    for keep in [true, false] {
        let dir = tempfile::tempdir()?;
        let app = Inner::new(dir.path().into())?;
        let (run, _rx) = Run::new();
        app.event("log", "before start");
        begin_run(&app, &run, &app.config(), keep)?;
        let seq = if keep { 1 } else { 2 };
        assert_eq!(app.snapshot().events.len(), usize::from(keep));
        assert_eq!(app.snapshot().events_seq, seq);
        app.event("log", "after start");
        assert_eq!(app.snapshot().events_seq, seq + 1);
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn session_terms_and_collector_health_follow_their_own_lifetimes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (run, _rx) = Run::new();
    let cfg = Settings {
        max_minutes: 7,
        estimate_cny_per_minute: 2.5,
        ..app.config()
    };
    let healthy = "「主播」正在直播，弹幕已接入";
    lock(&app.view).douyin = healthy.into();
    let before = Instant::now();
    let clock = begin_run(&app, &run, &cfg, false)?;
    let opened = app.snapshot();
    let path = dir.path().join("open-session.json");
    let mut journal: Value = config::read_json(&path)?;
    assert_eq!(journal["started"], opened.started);
    assert_eq!(opened.limit_at, opened.started + 420_000);
    assert_eq!(clock.deadline() - before, Duration::from_secs(420));
    assert_eq!(opened.elapsed_ms, Some(0));
    assert_eq!(opened.remaining_ms, Some(420_000));
    tokio::time::advance(Duration::from_secs(61)).await;
    let later = app.snapshot();
    assert_eq!(later.remaining_ms, Some(359_000));
    assert_eq!(later.elapsed_ms, Some(61_000));
    assert_eq!(opened.estimate_cny_per_minute, Some(2.5));
    assert_eq!(opened.douyin, healthy);
    assert!(opened.metrics.credits.is_none() && opened.metrics.billed_seconds.is_none());
    journal["id"] = json!("session");
    config::write_json(&path, &journal)?;
    save_report(
        &app,
        "session",
        &serde_json::from_str(
            r#"{"live":{"status":"ended","billed_seconds":101,"credits_cost":0}}"#,
        )?,
    )?;
    tokio::time::advance(Duration::from_secs(3)).await;
    release_run(&app).await;
    tokio::time::advance(Duration::from_secs(10)).await;
    let ended = app.snapshot();
    assert_eq!(ended.limit_at, 0);
    assert_eq!(ended.remaining_ms, None);
    assert_eq!(ended.elapsed_ms, Some(61_000));
    assert_eq!(ended.estimate_cny_per_minute, None);
    assert_eq!(ended.douyin, healthy);
    let report: Value = config::read_json(&dir.path().join("sessions.jsonl"))?;
    assert_eq!(report["ended"], ended.ended);
    assert_eq!(report["metrics"]["credits"], 0.0);
    assert_eq!(report["metrics"]["billed_seconds"], 101);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn limit_uses_the_start_deadline_and_only_the_first_request_logs_the_stop() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let cfg = Settings {
        max_minutes: 2,
        ..app.config()
    };
    let (run, _rx) = Run::new();
    let clock = begin_run(&app, &run, &cfg, false)?;
    // Even a late first poll of the supervisor must still stop at the original deadline.
    tokio::time::advance(Duration::from_secs(119)).await;
    let timer = tokio::spawn(enforce_limit(app.clone(), run.clone(), clock));
    tokio::task::yield_now().await;
    assert!(!run.stop.is_cancelled());
    tokio::time::advance(Duration::from_secs(1)).await;
    timer.await?;
    assert_eq!(Instant::now(), clock.deadline());
    assert_eq!(app.snapshot().remaining_ms, Some(0));
    assert_eq!(run.stop_reason.get(), Some(&StopReason::TimeLimit(2)));
    assert!(run.stop.is_cancelled());
    stop(&app)?;
    let events = app.snapshot().events;
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].text,
        "已达到设定连线时限（2 分钟），正在自动结束会话"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn operator_stop_wins_even_if_a_timer_already_selected_its_expiry_branch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (run, _rx) = Run::new();
    let clock = begin_run(&app, &run, &app.config(), false)?;
    let timer = tokio::spawn(enforce_limit(app.clone(), run.clone(), clock));
    stop(&app)?;
    timer.await?;
    run.request_stop(&app, StopReason::TimeLimit(5));
    run.request_stop(&app, StopReason::Lifecycle);
    assert_eq!(run.stop_reason.get(), Some(&StopReason::Operator));
    assert_eq!(app.snapshot().phase, "stopping");
    let events = app.snapshot().events;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].text, "操作员已请求结束连线");
    Ok(())
}

#[test]
fn concurrent_stop_requests_only_publish_the_winning_cause() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (run, _rx) = Run::new();
    begin_run(&app, &run, &app.config(), false)?;
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            barrier.wait();
            run.request_stop(&app, StopReason::TimeLimit(5));
        });
        barrier.wait();
        stop(&app)
    })?;
    assert!(run.stop.is_cancelled());
    let events = app.snapshot().events;
    assert_eq!(events.len(), 1);
    match run.stop_reason.get() {
        Some(StopReason::Operator) => assert_eq!(events[0].text, "操作员已请求结束连线"),
        Some(StopReason::TimeLimit(5)) => assert!(events[0].text.contains("自动结束会话")),
        reason => panic!("unexpected stop reason {reason:?}"),
    }
    Ok(())
}

#[test]
fn cancellation_waker_can_read_the_reason_and_late_connection_loss_cannot_reconnect() -> Result<()>
{
    use std::task::{Context, Wake, Waker};
    struct Observer(Arc<Run>, Mutex<Option<StopReason>>);
    impl Wake for Observer {
        fn wake(self: Arc<Self>) {
            *lock(&self.1) = self.0.stop_reason.get().copied();
        }
    }
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (run, _rx) = Run::new();
    begin_run(&app, &run, &app.config(), false)?;
    let observer = Arc::new(Observer(run.clone(), Mutex::default()));
    let waker = Waker::from(observer.clone());
    let mut cancelled = std::pin::pin!(run.stop.cancelled());
    assert!(
        cancelled
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    stop(&app)?;
    assert_eq!(*lock(&observer.1), Some(StopReason::Operator));
    assert!(!connection_lost(
        &app,
        &run,
        &anyhow::anyhow!("late close"),
        true
    ));
    let view = app.snapshot();
    assert_eq!(view.phase, "stopping");
    assert_eq!(view.metrics.interrupts, 0);
    assert_eq!(view.events.len(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_stop_before_create_skips_dispatch_and_retires_the_pending_journal() -> Result<()> {
    for reason in [
        StopReason::Operator,
        StopReason::TimeLimit(5),
        StopReason::Shutdown,
    ] {
        let dir = tempfile::tempdir()?;
        let mut app = Inner::new(dir.path().into())?;
        // Any regression attempting HTTP can only reach this loopback socket.
        let proxy = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        Arc::get_mut(&mut app).unwrap().http = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!(
                "http://{}",
                proxy.local_addr()?
            ))?)
            .build()?;
        let (run, rx) = Run::new();
        let clock = begin_run(&app, &run, &app.config(), false)?;
        match reason {
            StopReason::Operator => stop(&app)?,
            StopReason::TimeLimit(_) => tokio::time::advance(Duration::from_secs(300)).await,
            StopReason::Shutdown => app.quit.cancel(),
            StopReason::Lifecycle => unreachable!(),
        }
        let result = lifecycle(&app, &run, "", Value::Null, rx.wire, clock);
        tokio::select! {
            biased;
            _ = proxy.accept() => panic!("dispatched a create after stop"),
            result = result => result?,
        }
        assert_eq!(run.stop_reason.get(), Some(&reason));
        assert!(run.stop.is_cancelled());
        assert_eq!(app.snapshot().phase, "idle");
        assert!(!dir.path().join("open-session.json").exists());
        assert!(!dir.path().join("sessions.jsonl").exists());
    }
    Ok(())
}

#[tokio::test]
async fn a_stop_after_dispatch_keeps_waiting_for_the_creation_response() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (run, _rx) = Run::new();
    let clock = begin_run(&app, &run, &app.config(), false)?;
    let (reply, response) = tokio::sync::oneshot::channel();
    let dispatched = dispatch_create(&app, &run, clock, response);
    tokio::pin!(dispatched);
    assert!(futures_util::poll!(&mut dispatched).is_pending());
    stop(&app)?;
    assert!(futures_util::poll!(&mut dispatched).is_pending());
    reply.send(42).unwrap();
    assert_eq!(dispatched.await, Some(Ok(42)));
    Ok(())
}

#[test]
fn settlement_records_only_representable_cloud_values_and_keeps_real_zero() -> Result<()> {
    #[derive(Deserialize)]
    struct Report {
        metrics: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>>,
    }
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let journal = dir.path().join("open-session.json");
    let reports = dir.path().join("sessions.jsonl");
    for (seconds, credits, expected_seconds, expected_credits) in [
        ("0", "0", Some(0), Some(0.0)),
        (r#""0.0""#, r#""0.000""#, Some(0), Some(0.0)),
        (r#""1.23e2""#, r#""0.125""#, Some(123), Some(0.125)),
        ("0", "512.0000610351563", Some(0), None),
        ("0", "512.0000610351562", Some(0), Some(512.0000610351562)),
        ("18446744073709551615", "1.25", Some(u64::MAX), Some(1.25)),
        (
            r#""9007199254740993.0""#,
            "0.5",
            Some(9_007_199_254_740_993),
            Some(0.5),
        ),
        ("1.5", r#""NaN""#, None, None),
        (r#""1.00000000000000001""#, r#""inf""#, None, None),
        ("-1", "-0.01", None, None),
        ("18446744073709551616", r#""9007199254740993""#, None, None),
        ("1e999", "1e999", None, None),
        ("1e-999", r#""1e-999""#, None, None),
        (r#""oops""#, "null", None, None),
        ("null", "0", None, Some(0.0)),
        ("0", "{}", Some(0), None),
    ] {
        config::write_json(&journal, &json!({"id":"settled"}))?;
        let wire = format!(
            r#"{{"live":{{"status":"ended","billed_seconds":{seconds},"credits_cost":{credits}}}}}"#
        );
        save_report(&app, "settled", &serde_json::from_str(&wire)?)?;
        let metrics = app.snapshot().metrics;
        assert_eq!(metrics.billed_seconds, expected_seconds, "{wire}");
        assert_eq!(metrics.credits, expected_credits, "{wire}");
        let persisted = fs::read_to_string(&reports)?;
        let report: Report = serde_json::from_str(persisted.lines().last().unwrap())?;
        assert_eq!(
            report.metrics["billed_seconds"].get(),
            serde_json::to_string(&expected_seconds)?
        );
        assert_eq!(
            report.metrics["credits"].get(),
            serde_json::to_string(&expected_credits)?
        );
        assert!(!journal.exists());
    }
    Ok(())
}

#[tokio::test]
async fn stopping_and_releasing_a_session_clear_its_captions() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let (run, _rx) = Run::new();
    *lock(&app.run) = Some(run);
    lock(&app.conf).subtitles = true;
    app.phase("live", "");
    {
        let mut view = lock(&app.view);
        view.live_id = "session".into();
        view.set_subtitle("on air".into(), 10_000);
    }
    let mut events = app.stage_tx.subscribe();
    stop(&app)?;
    assert_eq!(events.try_recv()?["subtitle_until"], 0);
    assert!(app.snapshot().subtitle.is_empty());
    release_run(&app).await;
    let last = std::iter::from_fn(|| events.try_recv().ok())
        .last()
        .unwrap();
    assert_eq!(last["event"], "subtitle_state");
    assert_eq!(last["subtitle"], "");
    assert_eq!(lock(&app.view).subtitle_until, 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn room_health_survives_caption_expiry_and_the_session_limit_clears_the_next_line()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let cfg = Settings {
        live_platform: "douyin".into(),
        douyin_room: "123".into(),
        max_minutes: 1,
        subtitles: true,
        ..app.config()
    };
    let room = "正在直播，弹幕已接入";
    app.set_config(cfg.clone());
    lock(&app.view).douyin = room.into();
    let (run, _rx) = Run::new();
    let clock = begin_run(&app, &run, &cfg, true)?;
    app.phase("live", "");
    {
        let mut view = lock(&app.view);
        view.live_id = "session".into();
        view.set_subtitle("first line".into(), 2_000);
    }
    let caption = || Media::lock(&app).event(Part::Subtitle);
    assert_eq!(caption()["subtitle_ttl_ms"], 2_000);
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(caption()["subtitle"], "");
    let live = app.snapshot();
    assert_eq!(live.phase, "live");
    assert_eq!(live.douyin, room);
    assert!(live.collector_room_configured);
    assert_eq!(live.remaining_ms, Some(58_000));

    lock(&app.view).set_subtitle("second line".into(), 90_000);
    let mut events = app.stage_tx.subscribe();
    tokio::time::advance(Duration::from_secs(58)).await;
    enforce_limit(app.clone(), run.clone(), clock).await;
    assert!(run.stop.is_cancelled());
    let clear = events.try_recv()?;
    assert_eq!(clear["event"], "subtitle_state");
    assert_eq!(clear["subtitle_ttl_ms"], 0);
    let stopped = app.snapshot();
    assert_eq!(stopped.phase, "stopping");
    assert_eq!(stopped.douyin, room);
    assert_eq!(stopped.douyin_generation, live.douyin_generation);
    Ok(())
}
