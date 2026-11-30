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
    let deadline = begin_run(&app, &run, &cfg, false)?;
    let opened = app.snapshot();
    let path = dir.path().join("open-session.json");
    let mut journal: Value = config::read_json(&path)?;
    assert_eq!(journal["started"], opened.started);
    assert_eq!(opened.limit_at, opened.started + 420_000);
    assert_eq!(deadline - before, Duration::from_secs(420));
    assert_eq!(opened.estimate_cny_per_minute, Some(2.5));
    assert_eq!(opened.douyin, healthy);
    assert!(opened.metrics.credits.is_none() && opened.metrics.billed_seconds.is_none());
    journal["id"] = json!("session");
    config::write_json(&path, &journal)?;
    save_report(
        &app,
        "session",
        &json!({
            "live": {"status":"ended","billed_seconds":101,"credits_cost":0}
        }),
    )?;
    release_run(&app).await;
    let ended = app.snapshot();
    assert_eq!(ended.limit_at, 0);
    assert_eq!(ended.estimate_cny_per_minute, None);
    assert_eq!(ended.douyin, healthy);
    let report: Value = config::read_json(&dir.path().join("sessions.jsonl"))?;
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
    let deadline = begin_run(&app, &run, &cfg, false)?;
    // Even a late first poll of the supervisor must still stop at the original deadline.
    tokio::time::advance(Duration::from_secs(119)).await;
    let timer = tokio::spawn(enforce_limit(app.clone(), run.clone(), deadline, 2));
    tokio::task::yield_now().await;
    assert!(!run.stop.is_cancelled());
    tokio::time::advance(Duration::from_secs(1)).await;
    timer.await?;
    assert_eq!(Instant::now(), deadline);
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
    let deadline = begin_run(&app, &run, &app.config(), false)?;
    let timer = tokio::spawn(enforce_limit(app.clone(), run.clone(), deadline, 5));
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
