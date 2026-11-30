use crate::{
    audience,
    audio::checked,
    config::{self, Settings, key, now},
    media::{Media, Part},
    speech,
    state::{App, View, lock},
    vidu,
    wire::{self, Command, Packet},
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize},
    },
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, sleep, sleep_until},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingGift {
    pub author: Option<String>,
    pub gift_name: String,
    pub count: u64,
}

pub struct Run {
    journal_owner: uuid::Uuid,
    stop_reason: OnceLock<StopReason>,
    pub stop: CancellationToken,
    pub epoch: watch::Sender<u64>,
    pub wire: wire::queue::Sender,
    pub offers: speech::queue::Offers,
    pub choreo: watch::Sender<bool>,
    pub next_action: AtomicU64,
    pub history: Mutex<crate::replies::History>,
    pub variants: Mutex<crate::replies::Variants>,
    pub singing: AtomicBool,
    pub busy: AtomicBool,
    pub last_activity_ms: AtomicU64,
    pub last_song_end_ms: AtomicU64,
    pub last_ambient_ms: AtomicU64,
    pub last_join_welcome_ms: AtomicU64,
    pub song_gifts: Mutex<Vec<PendingGift>>,
    pub thanks_ready: tokio::sync::Notify,
    pub dance_gifts: Mutex<crate::dance::DanceGifts>,
    pub next_track_index: AtomicUsize,
}

pub struct Receivers {
    pub wire: wire::queue::Receiver,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopReason {
    Operator,
    TimeLimit(u32),
    Shutdown,
    Lifecycle,
}

#[derive(Clone, Copy)]
pub struct SessionClock {
    started: Instant,
    minutes: u32,
}

impl SessionClock {
    fn deadline(self) -> Instant {
        self.started + Duration::from_secs(u64::from(self.minutes) * 60)
    }

    pub fn sample(self, view: &mut View) {
        let at = Instant::now();
        view.elapsed_ms = Some((at - self.started).as_millis() as u64);
        let remaining = self.deadline().saturating_duration_since(at);
        view.remaining_ms = Some(remaining.as_nanos().div_ceil(1_000_000) as u64);
    }
}

#[derive(Default, Deserialize)]
pub struct StartRequest {
    #[serde(default)]
    keep_events: bool,
    #[serde(default, deserialize_with = "StartTerms::if_present")]
    confirmed_terms: Option<StartTerms>,
}

#[derive(Deserialize)]
struct StartTerms {
    max_minutes: u32,
    // Parse the exact number echoed by the desk with f64's correctly rounded parser.
    estimate_cny_per_minute: Box<serde_json::value::RawValue>,
}

impl StartTerms {
    fn if_present<'de, D: serde::Deserializer<'de>>(data: D) -> Result<Option<Self>, D::Error> {
        Self::deserialize(data).map(Some)
    }

    fn check(&self, cfg: &Settings) -> Result<()> {
        ensure!(
            self.max_minutes == cfg.max_minutes
                && self.estimate_cny_per_minute.get().parse::<f64>().ok()
                    == Some(cfg.estimate_cny_per_minute),
            "连线时限或估算单价已更改，请重新确认后开始连线"
        );
        Ok(())
    }
}

impl Run {
    pub fn new() -> (Arc<Self>, Receivers) {
        let (wire, wire_rx) = wire::queue::channel();
        let (epoch, _) = watch::channel(0);
        let (choreo, _) = watch::channel(false);
        let run = Arc::new(Self {
            journal_owner: uuid::Uuid::new_v4(),
            stop_reason: OnceLock::new(),
            stop: CancellationToken::new(),
            epoch,
            wire,
            offers: Default::default(),
            choreo,
            next_action: 0.into(),
            history: Default::default(),
            variants: Default::default(),
            singing: false.into(),
            busy: false.into(),
            last_activity_ms: 0.into(),
            last_song_end_ms: 0.into(),
            last_ambient_ms: 0.into(),
            last_join_welcome_ms: 0.into(),
            song_gifts: Default::default(),
            thanks_ready: Default::default(),
            dance_gifts: Default::default(),
            next_track_index: 0.into(),
        });
        (run, Receivers { wire: wire_rx })
    }

    fn request_stop(&self, app: &App, reason: StopReason) {
        self.stop_locked(app, reason, &mut Media::lock(app));
    }

    fn stop_locked(&self, app: &App, reason: StopReason, media: &mut Media<'_>) {
        if self.stop_reason.set(reason).is_err() {
            return;
        }
        let message = match reason {
            StopReason::Operator => Some("操作员已请求结束连线".to_owned()),
            StopReason::TimeLimit(minutes) => Some(format!(
                "已达到设定连线时限（{minutes} 分钟），正在自动结束会话"
            )),
            StopReason::Shutdown => Some("Vorela 正在退出".to_owned()),
            StopReason::Lifecycle => None,
        };
        if let Some(message) = message {
            app.phase("stopping", "正在结束云端会话");
            app.event("连线", message);
            media.changed(&[Part::Subtitle]);
        }
        self.stop.cancel();
    }
}
pub fn signal(app: &App, t: u8, p: Value) -> Result<()> {
    let r = app.active()?;
    let epoch = *r.epoch.borrow();
    r.wire
        .try_send(Packet {
            epoch,
            cmd: Command::Signal(t, p),
        })
        .context("信令队列已满或已关闭")?;
    Ok(())
}
fn begin_run(app: &App, run: &Arc<Run>, cfg: &Settings, keep_events: bool) -> Result<SessionClock> {
    let started = now();
    let clock = SessionClock {
        started: Instant::now(),
        minutes: cfg.max_minutes,
    };
    app.with_journal(|path| {
        config::write_json(
            path,
            &json!({"started":started,"id":null,"owner":run.journal_owner}),
        )
    })?;
    let mut media = Media::lock(app);
    lock(&app.seen).clear();
    lock(&app.screen).tone = None;
    let mut view = lock(&app.view);
    if !keep_events {
        view.clear_events();
    }
    *view = View {
        phase: "starting".into(),
        message: "正在创建云端会话".into(),
        started,
        limit_at: started + u64::from(clock.minutes) * 60_000,
        session_clock: Some(clock),
        estimate_cny_per_minute: Some(cfg.estimate_cny_per_minute),
        douyin: std::mem::take(&mut view.douyin),
        douyin_generation: view.douyin_generation,
        youtube_generation: view.youtube_generation,
        events: std::mem::take(&mut view.events),
        events_seq: view.events_seq,
        bgm_playing: view.bgm_playing,
        current_bgm: std::mem::take(&mut view.current_bgm),
        ..View::default()
    };
    drop(view);
    *lock(&app.run) = Some(run.clone());
    media.changed(&[Part::Bgm, Part::Subtitle]);
    Ok(clock)
}

async fn release_run(core: &App) {
    let _g = core.gate.lock().await;
    let mut media = Media::lock(core);
    {
        let mut sc = lock(&core.screen);
        sc.rtc = None;
        sc.poster = None;
        sc.song = None;
    }
    {
        let mut v = lock(&core.view);
        if v.ended == 0 {
            v.finish_timing(now());
        }
        v.set_subtitle(String::new(), 0);
        v.pending = 0;
        v.choreo = false;
        v.voice_busy = false;
        v.singing = false;
        v.current_song.clear();
    }
    media.changed(&[Part::Song, Part::Bgm, Part::Subtitle]);
    if let Some(run) = lock(&core.run).take() {
        crate::dance::gifts::discard(core, &run, false);
    }
}
pub async fn start(app: &App, request: StartRequest) -> Result<()> {
    let _g = app.gate.lock().await;
    ensure!(!app.quit.is_cancelled(), "Vorela 正在退出");
    ensure!(lock(&app.run).is_none(), "已有会话正在运行");
    ensure!(
        !app.dir.join("open-session.json").exists(),
        "请先核对上一场连线是否结束"
    );
    let cfg = app.config();
    if let Some(terms) = request.confirmed_terms {
        terms.check(&cfg)?;
    }
    let k = key("vidu")?.context("请先在设置中保存 Vidu 密钥")?;
    let body = vidu::create_body(app, &cfg).await?;
    let (run, rx) = Run::new();
    let mut supervisor = lock(&app.session_task);
    ensure!(!app.quit.is_cancelled(), "Vorela 正在退出");
    let clock = begin_run(app, &run, &cfg, request.keep_events)?;
    let core = app.clone();
    let active = run.clone();
    *supervisor = Some(tokio::spawn(async move {
        let mut workers = tokio::task::JoinSet::new();
        workers.spawn(speech::worker(core.clone(), active.clone()));
        workers.spawn(crate::choreo::worker(core.clone(), active.clone()));
        workers.spawn(crate::director::worker(core.clone(), active.clone()));
        workers.spawn(enforce_limit(core.clone(), active.clone(), clock));
        let result = lifecycle(&core, &active, &k, body, rx.wire, clock).await;
        active.request_stop(&core, StopReason::Lifecycle);
        if let Err(e) = result {
            let unresolved = core.dir.join("open-session.json").exists();
            core.phase(
                if unresolved { "unconfirmed" } else { "error" },
                &e.to_string(),
            );
            core.event("连线", e.to_string());
        }
        while workers.join_next().await.is_some() {}
        release_run(&core).await;
    }));
    Ok(())
}

async fn enforce_limit(app: App, run: Arc<Run>, clock: SessionClock) {
    tokio::select! {
        biased;
        _ = run.stop.cancelled() => (),
        _ = sleep_until(clock.deadline()) => run.request_stop(&app, StopReason::TimeLimit(clock.minutes)),
    }
}
fn pending_journal<T>(
    app: &App,
    run: &Run,
    write: impl FnOnce(&std::path::Path) -> Result<T>,
) -> Result<T> {
    app.with_journal(|path| {
        let entry: Value = config::read_json(path)?;
        ensure!(
            entry["id"].is_null() && entry["owner"] == run.journal_owner.to_string(),
            "会话日志归属已变更"
        );
        write(path)
    })
}

async fn dispatch_create<F: Future>(
    app: &App,
    run: &Run,
    clock: SessionClock,
    request: F,
) -> Option<F::Output> {
    tokio::pin!(request);
    // Serialize the first poll (dispatch) with stop. After dispatch we must receive the ID
    // even if stopped, so lifecycle can close the session or keep its recovery journal.
    let first_poll = {
        let mut media = Media::lock(app);
        if app.quit.is_cancelled() {
            run.stop_locked(app, StopReason::Shutdown, &mut media);
        } else if Instant::now() >= clock.deadline() {
            run.stop_locked(app, StopReason::TimeLimit(clock.minutes), &mut media);
        }
        if run.stop.is_cancelled() {
            return None;
        }
        request.as_mut().now_or_never()
    };
    Some(match first_poll {
        Some(result) => result,
        None => request.await,
    })
}

async fn lifecycle(
    app: &App,
    r: &Arc<Run>,
    k: &str,
    body: Value,
    mut rx: wire::queue::Receiver,
    clock: SessionClock,
) -> Result<()> {
    let Some(response) = dispatch_create(app, r, clock, vidu::create(app, k, body)).await else {
        pending_journal(app, r, |path| Ok(fs::remove_file(path)?))?;
        app.phase("idle", "已取消连线，未创建云端会话");
        return Ok(());
    };
    let raw = response.context("创建结果未确认，请核对 Vidu 控制台")?;
    if raw.status().is_client_error() && raw.status().as_u16() != 408 {
        pending_journal(app, r, |path| Ok(fs::remove_file(path)?))?;
        checked(raw, "Vidu").await?;
        unreachable!()
    }
    let created = vidu::created(raw).await?;
    let id = created.id;
    let started = lock(&app.view).started;
    lock(&app.view).live_id = id.clone();
    if let Err(e) = pending_journal(app, r, |path| {
        config::write_json(
            path,
            &json!({"started":started,"id":id,"owner":r.journal_owner}),
        )
    }) {
        let _ = wire::request_end(&id, k).await;
        return Err(e.context("会话日志写入失败，已请求关闭"));
    }
    let usable = created.rtc.is_some();
    lock(&app.screen).rtc = created.rtc;
    let mut collector = tokio::task::JoinSet::new();
    let cause = if usable && !r.stop.is_cancelled() {
        collector.spawn(audience::youtube(app.clone(), r.stop.clone()));
        connected(app, r, &id, k, &mut rx).await
    } else if !usable {
        "未收到有效的腾讯 RTC 观看凭证".into()
    } else {
        String::new()
    };
    r.request_stop(app, StopReason::Lifecycle);
    collector.shutdown().await;
    {
        let mut media = Media::lock(app);
        lock(&app.screen).rtc = None;
        app.phase("stopping", "正在核对云端结束状态");
        media.changed(&[Part::Subtitle]);
    }
    if !cause.is_empty() {
        app.event("连线", cause);
    }
    finish(app, k, &id).await
}
async fn connected(
    app: &App,
    r: &Arc<Run>,
    id: &str,
    k: &str,
    rx: &mut wire::queue::Receiver,
) -> String {
    for attempt in 0..3 {
        if r.stop.is_cancelled() {
            break;
        }
        if attempt > 0 {
            lock(&app.view).metrics.reconnects += 1;
            let delay = Duration::from_secs(attempt);
            tokio::select! {
                _ = r.stop.cancelled() => break,
                _ = sleep(delay) => (),
            }
            if let Ok(s) = vidu::query::<vidu::SessionStatus>(app, k, id, false).await
                && s.live.status == "ended"
            {
                break;
            }
        }
        match wire::serve(app, r, id, k, rx).await {
            Ok(()) => return String::new(),
            Err(e) => {
                if !connection_lost(app, r, &e, attempt < 2) {
                    break;
                }
                if attempt == 2 {
                    return "信令恢复失败，正在结束云端会话".into();
                }
            }
        }
    }
    String::new()
}

fn connection_lost(app: &App, run: &Run, error: &anyhow::Error, retry: bool) -> bool {
    let mut media = Media::lock(app);
    if run.stop.is_cancelled() {
        return false;
    }
    if retry {
        app.phase("reconnecting", "正在恢复同一场会话");
        speech::reset_stream(app, run, &mut media);
    }
    app.event("信令", format!("连接中断：{error}"));
    true
}

pub(crate) fn save_report(app: &App, id: &str, v: &vidu::SessionStatus) -> Result<()> {
    let ended = app.with_journal(|path| {
        let entry: Value = config::read_json(path)?;
        ensure!(entry["id"].as_str() == Some(id), "会话日志归属已变更");
        let s = &v.live;
        let recording = app.config().recording;
        let mut view = lock(&app.view);
        view.metrics.billed_seconds = s.billed_seconds();
        view.metrics.credits = s.credits();
        let ended = now();
        let report = json!({"id":id,"started":view.started,"ended":ended,"cloud_status":s.status,
        "metrics":view.metrics,"recording":recording});
        drop(view);
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(app.dir.join("sessions.jsonl"))?;
        writeln!(f, "{}", report)?;
        f.sync_data()?;
        fs::remove_file(path)?;
        Ok(ended)
    })?;
    lock(&app.view).finish_timing(ended);
    app.phase("ended", "Vidu 已确认会话结束");
    app.event("连线", "Vidu 已确认会话结束");
    Ok(())
}
pub async fn finish(app: &App, k: &str, id: &str) -> Result<()> {
    for i in 0..6 {
        if i > 0 {
            sleep(Duration::from_secs(2)).await;
        }
        if let Ok(v) = vidu::query::<vidu::SessionStatus>(app, k, id, false).await {
            if v.live.status == "ended" {
                return save_report(app, id, &v);
            }
            if v.live.status == "ending" {
                continue;
            }
        }
        if i == 0 || i == 3 {
            let _ = wire::request_end(id, k).await;
        }
    }
    bail!("云端尚未确认结束。请重试核对，或打开 Vidu 控制台检查该场次")
}
pub async fn recover(app: &App, manual: bool) -> Result<()> {
    let _g = app.gate.lock().await;
    ensure!(lock(&app.run).is_none(), "会话仍在处理中");
    let p = app.dir.join("open-session.json");
    let j: Value = config::read_json(&p).context("没有待核对的会话")?;
    if manual {
        let path = app.dir.join(format!("operator-confirmed-{}.json", now()));
        app.with_journal(|p| Ok(fs::rename(p, path)?))?;
        app.phase("idle", "操作员已在控制台核对并解除锁定");
        return Ok(());
    }
    let id = j["id"]
        .as_str()
        .context("创建响应缺少场次 ID，请在 Vidu 控制台核对此时段")?;
    lock(&app.view).live_id = id.to_owned();
    lock(&app.view).started = j["started"].as_u64().unwrap_or_default();
    let k = key("vidu")?.context("请填写本场使用的 Vidu 密钥")?;
    finish(app, &k, id).await
}
pub fn stop(app: &App) -> Result<()> {
    let mut media = Media::lock(app);
    let r = lock(&app.run).clone().context("当前没有云端会话")?;
    let reason = if app.quit.is_cancelled() {
        StopReason::Shutdown
    } else {
        StopReason::Operator
    };
    r.stop_locked(app, reason, &mut media);
    crate::dance::gifts::discard(app, &r, false);
    Ok(())
}

#[cfg(test)]
mod tests;
