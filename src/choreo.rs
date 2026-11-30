use crate::{
    config::now,
    media::Media,
    session::Run,
    state::{App, lock},
    wire::{self, Command, Packet},
};
use anyhow::{Result, ensure};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
pub fn enable(app: &App, yes: bool) -> Result<()> {
    let _admission = Media::lock(app);
    let run = app.active()?;
    ensure!(!run.stop.is_cancelled(), "请先建立数字人连线");
    ensure!(
        !yes || !app.config().actions.is_empty(),
        "请先在设置中填写动作编排"
    );
    let mut view = lock(&app.view);
    if view.choreo != yes {
        run.choreo.send_replace(yes);
        view.choreo = yes;
    }
    Ok(())
}
pub fn hold(app: &App, run: &Run) {
    run.next_action.store(
        now() + app.config().action_gap as u64 * 1000,
        Ordering::Relaxed,
    );
}

fn try_action(app: &App, run: &Run, next: usize) -> bool {
    let _admission = Media::lock(app);
    if !*run.choreo.borrow()
        || run.stop.is_cancelled()
        || now() < run.next_action.load(Ordering::Relaxed)
        || app.is_dancing()
        || run.singing.load(Ordering::Relaxed)
        || run.busy.load(Ordering::Relaxed)
        || lock(&app.view).phase != "live"
    {
        return false;
    }
    let config = app.config();
    if config.actions.is_empty() {
        return false;
    }
    let line = &config.actions[next % config.actions.len()];
    let packet = Packet {
        epoch: *run.epoch.borrow(),
        cmd: Command::ChoreoAction(run.choreo.subscribe(), wire::text_msg(line)),
    };
    if run.wire.try_send(packet).is_err() {
        return false;
    }
    app.event("编排", line.clone());
    hold(app, run);
    true
}

pub async fn worker(app: App, run: Arc<Run>) {
    let mut on = run.choreo.subscribe();
    let mut next = 0;
    loop {
        tokio::select! {
            biased;
            _ = run.stop.cancelled() => break,
            change = on.changed() => {
                if change.is_err() { break; }
                next = 0;
            }
            _ = tokio::time::sleep(Duration::from_millis(300)), if *on.borrow() => {
                if try_action(&app, &run, next) {
                    next = next.wrapping_add(1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Inner;
    use std::sync::Barrier;

    #[test]
    fn racing_consoles_commit_the_display_and_worker_setting_together() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = Inner::new(dir.path().into())?;
        let (run, rx) = Run::new();
        *lock(&app.run) = Some(run.clone());
        app.phase("live", "");
        lock(&app.conf).actions.push("wave".into());
        let start = Barrier::new(4);
        std::thread::scope(|scope| {
            for index in 0..4 {
                let (app, run, start) = (&app, &run, &start);
                scope.spawn(move || {
                    start.wait();
                    for turn in 0..200 {
                        enable(app, (index + turn) % 2 == 0).unwrap();
                        let _admission = Media::lock(app);
                        assert_eq!(*run.choreo.borrow(), app.snapshot().choreo);
                    }
                });
            }
        });

        // The timer branch selected while enabled, but a disable was committed
        // before the worker acquired the media lock to queue the action.
        enable(&app, true)?;
        assert!(*run.choreo.borrow());
        enable(&app, false)?;
        assert!(!try_action(&app, &run, 0));
        assert!(rx.wire.try_recv().is_err());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn the_worker_cycles_configured_actions_and_waits_for_the_configured_gap() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = Inner::new(dir.path().into())?;
        let (run, mut rx) = Run::new();
        *lock(&app.run) = Some(run.clone());
        app.phase("live", "");
        {
            let mut cfg = lock(&app.conf);
            cfg.actions = vec!["wave".into(), "nod".into()];
            cfg.action_gap = 7;
        }
        enable(&app, true)?;
        let worker = tokio::spawn(worker(app.clone(), run.clone()));
        for expected in ["wave", "nod", "wave"] {
            let start = now();
            let packet = rx.wire.recv().await.unwrap();
            assert!(
                matches!(packet.cmd, Command::ChoreoAction(_, body) if body["text_msg"]["content"] == expected)
            );
            assert!(run.next_action.load(Ordering::Relaxed) >= start + 7000);
            assert!(
                tokio::time::timeout(Duration::from_millis(601), rx.wire.recv())
                    .await
                    .is_err()
            );
            enable(&app, true)?;
            run.next_action.store(0, Ordering::Relaxed);
        }
        enable(&app, false)?;
        assert!(
            tokio::time::timeout(Duration::from_secs(1), rx.wire.recv())
                .await
                .is_err()
        );
        run.stop.cancel();
        worker.await?;
        Ok(())
    }
}
