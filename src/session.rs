use crate::{
    audience,
    audio::checked,
    config::{self, key, now},
    media::{Media, Part},
    speech,
    state::{App, View, lock},
    vidu,
    wire::{self, Command, Packet},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize},
    },
    time::Duration,
};
use tokio::{sync::watch, time::sleep};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingGift {
    pub author: Option<String>,
    pub gift_name: String,
    pub count: u64,
}

pub struct Run {
    journal_owner: uuid::Uuid,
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

impl Run {
    pub fn new() -> (Arc<Self>, Receivers) {
        let (wire, wire_rx) = wire::queue::channel();
        let (epoch, _) = watch::channel(0);
        let (choreo, _) = watch::channel(false);
        let run = Arc::new(Self {
            journal_owner: uuid::Uuid::new_v4(),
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
fn reset_view(app: &App, keep_events: bool) {
    let mut media = crate::media::Media::lock(app);
    lock(&app.seen).clear();
    lock(&app.screen).tone = None;
    let mut view = lock(&app.view);
    if !keep_events {
        view.clear_events();
    }
    *view = View {
        phase: "starting".into(),
        message: "正在创建云端会话".into(),
        started: now(),
        events: std::mem::take(&mut view.events),
        events_seq: view.events_seq,
        bgm_playing: view.bgm_playing,
        current_bgm: std::mem::take(&mut view.current_bgm),
        ..View::default()
    };
    drop(view);
    media.changed(&[Part::Bgm, Part::Subtitle]);
}

async fn release_run(core: &App) {
    let _g = core.gate.lock().await;
    let mut media = crate::media::Media::lock(core);
    {
        let mut sc = lock(&core.screen);
        sc.rtc = None;
        sc.poster = None;
        sc.song = None;
    }
    {
        let mut v = lock(&core.view);
        v.set_subtitle(String::new(), 0);
        v.ended = now();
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
pub async fn start(app: &App, keep_events: bool) -> Result<()> {
    let _g = app.gate.lock().await;
    ensure!(!app.quit.is_cancelled(), "Vorela 正在退出");
    ensure!(lock(&app.run).is_none(), "已有会话正在运行");
    ensure!(
        !app.dir.join("open-session.json").exists(),
        "请先核对上一场连线是否结束"
    );
    let k = key("vidu")?.context("请先在设置中保存 Vidu 密钥")?;
    let cfg = app.config();
    let body = vidu::create_body(app, &cfg).await?;
    let (run, rx) = Run::new();
    let mut supervisor = lock(&app.session_task);
    {
        let mut slot = lock(&app.run);
        ensure!(!app.quit.is_cancelled(), "Vorela 正在退出");
        app.with_journal(|path| {
            config::write_json(
                path,
                &json!({"started":now(),"id":null,"owner":run.journal_owner}),
            )
        })?;
        *slot = Some(run.clone());
    }
    reset_view(app, keep_events);
    let core = app.clone();
    let active = run.clone();
    *supervisor = Some(tokio::spawn(async move {
        let mut workers = tokio::task::JoinSet::new();
        workers.spawn(speech::worker(core.clone(), active.clone()));
        workers.spawn(crate::choreo::worker(core.clone(), active.clone()));
        workers.spawn(crate::director::worker(core.clone(), active.clone()));
        let timer = active.stop.clone();
        let limit = workers.spawn(async move {
            sleep(Duration::from_secs(cfg.max_minutes as u64 * 60)).await;
            timer.cancel();
        });
        if let Err(e) = lifecycle(&core, &active, &k, body, rx.wire).await {
            let unresolved = core.dir.join("open-session.json").exists();
            core.phase(
                if unresolved { "unconfirmed" } else { "error" },
                &e.to_string(),
            );
            core.event("连线", e.to_string());
        }
        active.stop.cancel();
        limit.abort();
        while workers.join_next().await.is_some() {}
        release_run(&core).await;
    }));
    Ok(())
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
async fn lifecycle(
    app: &App,
    r: &Arc<Run>,
    k: &str,
    body: Value,
    mut rx: wire::queue::Receiver,
) -> Result<()> {
    let raw = vidu::create(app, k, body)
        .await
        .context("创建结果未确认，请核对 Vidu 控制台")?;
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
    let mut cause = String::new();
    if usable && !r.stop.is_cancelled() {
        let mut collector = tokio::task::JoinSet::new();
        collector.spawn(audience::youtube(app.clone(), r.stop.clone()));
        cause = connected(app, r, &id, k, &mut rx).await;
        collector.shutdown().await;
    } else if !usable {
        cause = "未收到有效的腾讯 RTC 观看凭证".into();
    }
    r.stop.cancel();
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
            if let Ok(s) = vidu::query(app, k, id, false).await
                && ended(&s)
            {
                break;
            }
        }
        match wire::serve(app, r, id, k, rx).await {
            Ok(()) => return String::new(),
            Err(e) => {
                if attempt < 2 {
                    let mut media = crate::media::Media::lock(app);
                    app.phase("reconnecting", "正在恢复同一场会话");
                    speech::reset_stream(app, r, &mut media);
                }
                app.event("信令", format!("连接中断：{e}"));
                if attempt == 2 {
                    return "信令恢复失败，正在结束云端会话".into();
                }
            }
        }
    }
    String::new()
}
fn ended(v: &Value) -> bool {
    v.pointer("/live/status").and_then(Value::as_str) == Some("ended")
}
fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}
pub(crate) fn save_report(app: &App, id: &str, v: &Value) -> Result<()> {
    app.with_journal(|path| {
        let entry: Value = config::read_json(path)?;
        ensure!(entry["id"].as_str() == Some(id), "会话日志归属已变更");
        let s = &v["live"];
        let recording = app.config().recording;
        let mut view = lock(&app.view);
        view.metrics.billed_seconds = number(&s["billed_seconds"]).map(|x| x as u64);
        view.metrics.credits = number(&s["credits_cost"]);
        let report = json!({"id":id,"started":view.started,"ended":now(),"cloud_status":s["status"],
        "metrics":view.metrics,"recording":recording});
        drop(view);
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(app.dir.join("sessions.jsonl"))?;
        writeln!(f, "{}", report)?;
        f.sync_data()?;
        fs::remove_file(path)?;
        Ok(())
    })?;
    app.phase("ended", "Vidu 已确认会话结束");
    app.event("连线", "Vidu 已确认会话结束");
    Ok(())
}
pub async fn finish(app: &App, k: &str, id: &str) -> Result<()> {
    for i in 0..6 {
        if i > 0 {
            sleep(Duration::from_secs(2)).await;
        }
        if let Ok(v) = vidu::query(app, k, id, false).await {
            if ended(&v) {
                return save_report(app, id, &v);
            }
            if v.pointer("/live/status").and_then(Value::as_str) == Some("ending") {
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
    app.phase("stopping", "正在结束云端会话");
    r.stop.cancel();
    media.changed(&[Part::Subtitle]);
    crate::dance::gifts::discard(app, &r, false);
    Ok(())
}

#[cfg(test)]
mod view_tests {
    #[tokio::test]
    async fn stopping_and_releasing_a_session_clear_its_captions() -> anyhow::Result<()> {
        use super::*;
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

    #[test]
    fn session_start_preserves_or_advances_the_event_sequence() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        app.event("log", "before start");
        super::reset_view(&app, true);
        assert_eq!(app.snapshot().events.len(), 1);
        assert_eq!(app.snapshot().events_seq, 1);
        super::reset_view(&app, false);
        assert!(app.snapshot().events.is_empty());
        assert_eq!(app.snapshot().events_seq, 2);
        app.event("log", "after start");
        assert_eq!(app.snapshot().events_seq, 3);
        Ok(())
    }
}
