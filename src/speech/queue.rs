use super::{App, Job, Offer, Run, lock, now};
use anyhow::{Result, ensure};
use std::{collections::VecDeque, sync::Mutex};
use tokio::sync::Notify;

pub const JOB_CAPACITY: usize = 24;
pub const GIFT_CAPACITY: usize = 12;

#[derive(Default)]
struct Queues {
    regular: VecDeque<Offer>,
    gifts: VecDeque<Offer>,
}

#[derive(Default)]
pub struct Offers {
    queues: Mutex<Queues>,
    ready: Notify,
}

impl Offers {
    pub(super) fn push(
        &self,
        app: &App,
        run: &Run,
        job: Job,
        priority: bool,
        expected_epoch: Option<u64>,
    ) -> Result<()> {
        let mut queues = lock(&self.queues);
        let epoch = *run.epoch.borrow();
        ensure!(
            expected_epoch.is_none_or(|expected| expected == epoch),
            "会话或播出队列已经切换，请重新选择音频"
        );
        ensure!(!run.stop.is_cancelled(), "播出内容已取消");
        let (queue, limit) = if priority {
            (&mut queues.gifts, GIFT_CAPACITY)
        } else {
            (&mut queues.regular, JOB_CAPACITY)
        };
        ensure!(queue.len() < limit, "播出队列已满或已关闭");
        queue.push_back(Offer {
            epoch,
            at: now(),
            job,
        });
        lock(&app.view).pending += 1;
        self.ready.notify_one();
        Ok(())
    }

    // Synchronize epoch assignment, slot reclamation and the visible count, even while paused.
    pub(super) fn invalidate(&self, app: &App, run: &Run) {
        let mut queues = lock(&self.queues);
        run.epoch.send_modify(|epoch| {
            *epoch = epoch.wrapping_add(1);
            run.wire.invalidate(*epoch);
        });
        let removed = queues.regular.len() + queues.gifts.len();
        queues.regular.clear();
        queues.gifts.clear();
        let mut view = lock(&app.view);
        view.pending = view.pending.saturating_sub(removed as u32);
    }

    pub fn pop(&self, app: &App, priority: bool) -> Option<Offer> {
        let mut queues = lock(&self.queues);
        let offer = if priority {
            queues.gifts.pop_front()
        } else {
            queues.regular.pop_front()
        }?;
        let mut view = lock(&app.view);
        view.pending = view.pending.saturating_sub(1);
        Some(offer)
    }

    pub async fn next(&self, app: &App) -> (Offer, bool) {
        loop {
            let wake = self.ready.notified();
            if let Some(offer) = self.pop(app, true) {
                return (offer, true);
            }
            if let Some(offer) = self.pop(app, false) {
                return (offer, false);
            }
            wake.await;
        }
    }
}
