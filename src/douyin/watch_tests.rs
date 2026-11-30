use super::*;
use crate::state::Inner;
use tokio::time::timeout;

async fn stalled_close(app: &App, target: &Target) -> Outcome {
    use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};
    // A close frame cannot fit into the transport while the peer is not reading.
    let (stream, _peer) = tokio::io::duplex(1);
    let mut ws = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
    let close = ws.close(None);
    tokio::pin!(close);
    assert!(futures_util::poll!(&mut close).is_pending());
    close_socket(
        Outcome::Lost("disconnected".into()),
        target_change(app, Some(target)),
        close,
    )
    .await
}

#[tokio::test]
async fn stalled_websocket_close_observes_room_change_quit_and_its_own_deadline() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let mut cfg = app.config();
    cfg.live_platform = "douyin".into();
    cfg.douyin_room = "123".into();
    app.set_config(cfg.clone());
    let target = Target::of(&app).unwrap();
    let closing = stalled_close(&app, &target);
    tokio::pin!(closing);
    assert!(futures_util::poll!(&mut closing).is_pending());
    cfg.douyin_room = "456".into();
    app.set_config(cfg);
    assert!(matches!(
        timeout(Duration::from_millis(250), closing).await?,
        Outcome::Changed
    ));
    let current = Target::of(&app).unwrap();
    assert!(matches!(
        timeout(Duration::from_secs(3), stalled_close(&app, &current)).await?,
        Outcome::Lost(_)
    ));
    let quitting = stalled_close(&app, &current);
    tokio::pin!(quitting);
    assert!(futures_util::poll!(&mut quitting).is_pending());
    app.quit.cancel();
    assert!(matches!(
        timeout(Duration::from_millis(250), quitting).await?,
        Outcome::Quit
    ));
    Ok(())
}

#[tokio::test]
async fn idle_and_backoff_waits_wake_for_relevant_changes_and_quit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    let mut idle = Box::pin(pause(&app, &mut combos, None, Duration::from_secs(3600)));
    assert!(futures_util::poll!(&mut idle).is_pending());
    let mut cfg = app.config();
    cfg.live_platform = "douyin".into();
    cfg.douyin_room = "123".into();
    app.set_config(cfg.clone());
    assert!(!timeout(Duration::from_millis(250), idle).await?);
    let target = Target::of(&app).unwrap();
    let mut wait = Box::pin(pause(
        &app,
        &mut combos,
        Some(&target),
        Duration::from_secs(60),
    ));
    assert!(futures_util::poll!(&mut wait).is_pending());
    cfg.bgm_volume = 72;
    app.set_config(cfg.clone());
    assert!(futures_util::poll!(&mut wait).is_pending());
    cfg.douyin_room = "456".into();
    app.set_config(cfg);
    assert!(!timeout(Duration::from_millis(250), wait).await?);
    // A change committed between taking the target and subscribing cannot be lost.
    assert!(
        !timeout(
            Duration::from_millis(250),
            pause(&app, &mut combos, Some(&target), Duration::from_secs(60))
        )
        .await?
    );
    let current = Target::of(&app);
    let mut wait = Box::pin(pause(
        &app,
        &mut combos,
        current.as_ref(),
        Duration::from_secs(60),
    ));
    assert!(futures_util::poll!(&mut wait).is_pending());
    app.quit.cancel();
    assert!(timeout(Duration::from_millis(250), wait).await?);
    Ok(())
}

#[tokio::test]
async fn a_connected_collector_switches_rooms_without_a_poll_tick() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let server = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let mut cfg = app.config();
    cfg.live_platform = "douyin".into();
    cfg.douyin_room = "123".into();
    cfg.douyin_port = server.local_addr()?.port();
    cfg.douyin_program = "douyinLive".into();
    app.set_config(cfg.clone());
    let task = tokio::spawn({
        let app = app.clone();
        async move { listen(&app, &Target::of(&app).unwrap(), &mut Combos::default()).await }
    });
    let (socket, _) = server.accept().await?;
    let _peer = tokio_tungstenite::accept_async(socket).await?;
    timeout(Duration::from_secs(2), async {
        while !lock(&app.view).douyin.contains("douyinLive，") {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    cfg.douyin_room = "456".into();
    app.set_config(cfg);
    assert!(matches!(
        timeout(Duration::from_millis(250), task).await??,
        Outcome::Changed
    ));
    Ok(())
}
