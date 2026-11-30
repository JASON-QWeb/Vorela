use crate::{
    audience::Incoming,
    config::{Settings, now},
    director::format_gift_summary,
    session::{PendingGift, Run},
    speech::{Job, Offer},
    state::{App, lock},
};
use std::collections::VecDeque;
use uuid::Uuid;

const MAX_DETAILS: usize = 100;
const MAX_LINES: usize = 100;

#[derive(Clone)]
pub struct ThankLine {
    pub id: Uuid,
    pub text: String,
    pub count: u64,
}
impl ThankLine {
    fn new(text: String, count: u64) -> Self {
        Self {
            id: Uuid::new_v4(),
            text,
            count,
        }
    }
}

#[derive(Default)]
struct Batch {
    entries: Vec<(String, PendingGift)>,
    other: u64,
}

impl Batch {
    fn add(&mut self, platform: &str, input: &Incoming, gift: PendingGift) {
        let key = match input
            .viewer_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(id) => format!("{platform}/id/{id}"),
            None => format!("{platform}/name/{}", input.author.trim()),
        };
        if let Some((_, g)) = self
            .entries
            .iter_mut()
            .find(|(k, g)| *k == key && g.gift_name == gift.gift_name)
        {
            g.count = g.count.saturating_add(gift.count);
        } else if self.entries.len() < MAX_DETAILS {
            self.entries.push((key, gift));
        } else {
            self.other = self.other.saturating_add(gift.count);
        }
    }

    fn count(&self) -> u64 {
        self.entries
            .iter()
            .fold(self.other, |n, (_, g)| n.saturating_add(g.count))
    }

    fn lines(self, cfg: &Settings) -> Vec<ThankLine> {
        let mut lines = Vec::new();
        let english = cfg.is_english();
        let mut summary = String::new();
        let mut count = 0u64;
        let thank = |s: &str| {
            if english {
                format!("Thank you to {s}!")
            } else {
                format!("谢谢{s}！")
            }
        };
        for (_, gift) in self.entries {
            if !cfg.auto_thank_gifts {
                let text = crate::audience::read_gift(
                    english,
                    gift.author.as_deref(),
                    &gift.gift_name,
                    gift.count,
                );
                lines.push(ThankLine::new(text, gift.count));
                continue;
            }
            let item = format_gift_summary(cfg, std::slice::from_ref(&gift));
            if summary.chars().count() + item.chars().count() > 480 {
                lines.push(ThankLine::new(thank(&summary), count));
                summary.clear();
                count = 0;
            }
            if !summary.is_empty() {
                summary.push_str(if english { ", " } else { "、" });
            }
            summary.push_str(&item);
            count = count.saturating_add(gift.count);
        }
        if count > 0 {
            lines.push(ThankLine::new(thank(&summary), count));
        }
        if self.other > 0 {
            lines.push(collective(english, self.other));
        }
        lines
    }
}

fn collective(english: bool, count: u64) -> ThankLine {
    let text = if english {
        format!("Thank you for the rest of the gifts, too! I counted {count} more.")
    } else {
        format!("还有{count}份礼物，也一起谢谢大家！")
    };
    ThankLine::new(text, count)
}

#[derive(Default)]
pub struct DanceGifts {
    sending: Option<Uuid>,
    held: Batch,
    ready: VecDeque<ThankLine>,
    overflow: u64,
}

impl DanceGifts {
    fn settle(&mut self, cfg: &Settings) -> (u64, u64) {
        let held = std::mem::take(&mut self.held);
        if cfg.tts_mode == "system" || !(cfg.auto_thank_gifts || cfg.audience_mode == "read") {
            return (0, 0);
        }
        let omitted = held.other;
        let mut excess = 0u64;
        for line in held.lines(cfg) {
            if self.ready.len() < MAX_LINES {
                self.ready.push_back(line);
            } else {
                excess = excess.saturating_add(line.count);
            }
        }
        self.overflow = self.overflow.saturating_add(excess);
        (omitted, excess)
    }

    pub fn pending(&self) -> u32 {
        self.ready.len() as u32 + u32::from(self.overflow > 0)
    }

    fn next(&mut self, english: bool) -> Option<ThankLine> {
        if self.overflow > 0 && self.ready.len() < MAX_LINES {
            self.ready
                .push_back(collective(english, std::mem::take(&mut self.overflow)));
        }
        self.ready.front().cloned()
    }

    fn unspoken(&self) -> u64 {
        self.ready.iter().fold(
            self.held.count().saturating_add(self.overflow),
            |n, line| n.saturating_add(line.count),
        )
    }
}

// Media admission is held by receive_gift through buffering or normal enqueue.
pub fn buffer_gift(
    app: &App,
    run: &Run,
    platform: &str,
    input: &Incoming,
    gift: PendingGift,
) -> bool {
    let dancing = app.is_dancing();
    if !dancing && lock(&app.view).phase != "reconnecting" {
        return false;
    }
    let mut ledger = lock(&run.dance_gifts);
    if run.stop.is_cancelled() {
        return false;
    }
    ledger.held.add(platform, input, gift);
    drop(ledger);
    if !dancing {
        settle_for_run(app, run);
    }
    true
}

fn settle_for_run(app: &App, run: &Run) {
    let cfg = app.config();
    let (omitted, excess) = lock(&run.dance_gifts).settle(&cfg);
    if omitted > 0 {
        app.event(
            "礼物暂存",
            format!("有{omitted}份礼物超出明细上限，已计入汇总答谢"),
        );
    }
    if excess > 0 {
        app.event(
            "礼物暂存",
            format!("答谢队列已满，{excess}份礼物计入汇总答谢"),
        );
    }
    run.thanks_ready.notify_one();
}

pub(super) fn settle(app: &App) {
    let run = lock(&app.run).clone();
    if let Some(run) = run {
        settle_for_run(app, &run);
    }
}

pub fn discard(app: &App, run: &Run, operator: bool) {
    retire_started(app, run);
    let n = std::mem::take(&mut *lock(&run.dance_gifts)).unspoken();
    if n > 0 {
        let message = if operator {
            format!("操作员打断播出，已取消{n}份礼物的答谢")
        } else {
            format!("会话已结束，仍有{n}份礼物未播出答谢")
        };
        app.event("舞后谢礼", message);
    }
}

pub fn current(run: &Run, id: Uuid) -> bool {
    lock(&run.dance_gifts)
        .ready
        .front()
        .is_some_and(|line| line.id == id)
}

// Mark before the socket write: a failed or cancelled write can already have reached the peer.
pub fn start_frame(run: &Run, id: Uuid) -> bool {
    let mut ledger = lock(&run.dance_gifts);
    if ledger.ready.front().is_some_and(|line| line.id == id) {
        ledger.sending = Some(id);
        return true;
    }
    false
}

pub fn complete(run: &Run, id: Uuid) -> Option<ThankLine> {
    let mut ledger = lock(&run.dance_gifts);
    if ledger.ready.front()?.id != id {
        return None;
    }
    ledger.sending = None;
    ledger.ready.pop_front()
}

pub fn retire_started(app: &App, run: &Run) {
    let line = {
        let mut ledger = lock(&run.dance_gifts);
        ledger
            .sending
            .take()
            .and_then(|id| ledger.ready.pop_front_if(|line| line.id == id))
    };
    if let Some(line) = line {
        app.event(
            "舞后谢礼",
            format!(
                "答谢音频已部分发送或送达未确认，{}份礼物不再重播",
                line.count
            ),
        );
    }
}

pub async fn offer(app: &App, run: &Run) -> Offer {
    loop {
        let wake = run.thanks_ready.notified();
        if lock(&app.view).phase == "live" {
            let epoch = *run.epoch.borrow();
            if let Some(line) = lock(&run.dance_gifts).next(app.config().is_english()) {
                return Offer {
                    epoch,
                    at: now(),
                    job: Job::DanceThanks(line),
                };
            }
        }
        wake.await;
    }
}
