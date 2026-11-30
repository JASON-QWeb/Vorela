use crate::{
    config::{self, Settings, Tokens, now},
    file_cache::Catalog,
    prompt_store,
    services::{LocalModel, ModelService},
    session::{Run, SessionClock},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
#[derive(Clone, Serialize)]
pub struct Event {
    pub at: u64,
    pub kind: String,
    pub text: String,
    #[serde(flatten)]
    audience: Option<AudienceMessage>,
}
#[derive(Clone, Serialize)]
struct AudienceMessage {
    seq: u64,
    author: String,
    raw_text: String,
    #[serde(flatten)]
    gift: Option<GiftDetails>,
}
#[derive(Clone, Serialize)]
struct GiftDetails {
    gift_name: String,
    gift_count: u32,
}
#[derive(Clone, Default, Serialize)]
pub struct Metrics {
    pub pcm_bytes: u64,
    pub utterances: u32,
    pub actions_sent: u32,
    pub interrupts: u32,
    pub reconnects: u32,
    pub inputs: u32,
    pub last_first_audio_ms: Option<u64>,
    pub last_reply: Option<ReplyMetrics>,
    pub first_frame_ms: Option<u64>,
    pub billed_seconds: Option<u64>,
    pub credits: Option<f64>,
    pub output_fps: Option<f64>,
    pub output_width: Option<u64>,
    pub output_height: Option<u64>,
}

#[derive(Clone, Default, Serialize)]
pub struct ReplyMetrics {
    pub source: &'static str,
    pub queue_ms: Option<u64>,
    pub tts_ms: Option<u64>,
    pub first_audio_ms: Option<u64>,
    #[serde(flatten)]
    pub generation: crate::dialogue::GenerationStats,
}
#[derive(Clone, Default, Serialize)]
pub struct View {
    pub phase: String,
    pub message: String,
    pub live_id: String,
    pub started: u64,
    pub limit_at: u64,
    #[serde(skip)]
    pub session_clock: Option<SessionClock>,
    pub elapsed_ms: Option<u64>,
    pub remaining_ms: Option<u64>,
    pub estimate_cny_per_minute: Option<f64>,
    pub ended: u64,
    pub subtitle: String,
    pub subtitle_id: Option<uuid::Uuid>,
    pub subtitle_until: u64,
    #[serde(skip)]
    pub(crate) subtitle_deadline: Option<Instant>,
    pub metrics: Metrics,
    pub events: VecDeque<Event>,
    pub events_seq: u64,
    pub output: String,
    pub input: String,
    pub youtube_generation: u64,
    /// Douyin comment collector state; empty when no room is set.
    pub douyin: String,
    pub douyin_generation: u64,
    pub collector_platform: String,
    pub collector_room_configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub youtube_key_configured: Option<bool>,
    pub pending: u32,
    pub voice_busy: bool,
    pub singing: bool,
    pub current_song: String,
    pub bgm_playing: bool,
    pub current_bgm: String,
    pub bgm_status: String,
    pub choreo: bool,
}
impl View {
    fn push_event(&mut self, kind: String, text: String, audience: Option<AudienceMessage>) {
        if self.events.len() >= 120 {
            self.events.pop_front();
        }
        self.events.push_back(Event {
            at: now(),
            kind,
            text,
            audience,
        });
        self.events_seq += 1;
    }

    pub fn finish_timing(&mut self, ended: u64) {
        if let Some(clock) = self.session_clock.take() {
            clock.sample(self);
        }
        self.remaining_ms = None;
        self.limit_at = 0;
        self.estimate_cny_per_minute = None;
        self.ended = ended;
    }

    fn invalidate_douyin(&mut self) {
        self.douyin_generation += 1;
        self.douyin.clear();
    }

    fn invalidate_youtube(&mut self) {
        self.youtube_generation += 1;
        self.input.clear();
    }

    pub fn set_subtitle(&mut self, text: String, ms: u64) {
        if text.is_empty() {
            self.subtitle_id = None;
            self.subtitle_until = 0;
            self.subtitle_deadline = None;
        } else {
            self.subtitle_id = Some(uuid::Uuid::new_v4());
            self.subtitle_until = now() + ms;
            self.subtitle_deadline = Some(Instant::now() + std::time::Duration::from_millis(ms));
        }
        self.subtitle = text;
    }

    pub fn subtitle_ttl_ms(&self) -> u64 {
        self.subtitle_deadline.map_or(0, |deadline| {
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64
        })
    }

    pub fn clear_events(&mut self) {
        self.events.clear();
        self.events_seq += 1;
    }
}

#[derive(Clone)]
pub struct MonitorFrame {
    pub seq: u64,
    pub source: String,
    pub at: Instant,
    pub bytes: bytes::Bytes,
}
impl MonitorFrame {
    pub fn dance_source(claim: uuid::Uuid, playback: uuid::Uuid) -> String {
        format!("dance/{claim}/{playback}")
    }
    pub fn rtc_source(claim: uuid::Uuid, live_id: &str) -> String {
        format!("rtc/{claim}/{live_id}")
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Rtc {
    pub app_id: String,
    pub channel_id: String,
    pub user_id: String,
    pub token: String,
}
#[derive(Clone)]
pub struct StageSong {
    pub prepared_version: u64,
    pub playback_id: String,
    pub track_id: String,
    pub title: String,
    pub state: String, // "prepare" | "play"
    pub started_at: Option<Instant>,
    pub volume: f32,
}
impl StageSong {
    pub fn snapshot(&self, time: Instant) -> Value {
        let elapsed_ms = self.started_at.map_or(0, |start| {
            time.saturating_duration_since(start).as_millis() as u64
        });
        serde_json::json!({
            "playback_id": self.playback_id, "track_id": self.track_id, "title": self.title,
            "state": self.state, "elapsed_ms": elapsed_ms, "volume": self.volume,
        })
    }
}
#[derive(Default)]
pub struct Screen {
    pub lease: String,
    pub lease_epoch: u64,
    pub lease_start_epoch: u64,
    pub claim_id: Option<uuid::Uuid>,
    revoked_claims: Vec<(String, uuid::Uuid)>,
    pub seen: Option<Instant>,
    pub rtc: Option<Rtc>,
    pub tone: Option<crate::soundcheck::Tone>,
    pub poster: Option<MonitorFrame>,
    pub monitor_seq: u64,
    pub song: Option<StageSong>,
    pub dance: Option<crate::dance::Playback>,
    pub bgm_enabled: bool,
    pub bgm_index: usize,
    pub requested_bgm: Option<crate::library::BgmTrack>,
    pub bgm_requests: VecDeque<crate::library::BgmTrack>,
    pub failed_bgm: std::collections::HashSet<uuid::Uuid>,
    pub bgm_revision: u64,
}
impl Screen {
    pub fn monitor(&self, live_id: &str) -> (Option<String>, Option<&MonitorFrame>) {
        let Some(claim) = self.claim_id.filter(|_| {
            self.seen
                .is_some_and(|seen| seen.elapsed() < crate::dance::LEASE)
        }) else {
            return (None, None);
        };
        let (source, poster) = if let Some(dance) = &self.dance {
            (
                MonitorFrame::dance_source(claim, dance.id),
                dance.poster.as_ref(),
            )
        } else if self.rtc.is_some() && !live_id.is_empty() {
            (
                MonitorFrame::rtc_source(claim, live_id),
                self.poster.as_ref(),
            )
        } else {
            return (None, None);
        };
        let frame = poster.filter(|f| {
            f.source == source && f.at.elapsed() < std::time::Duration::from_millis(6500)
        });
        (Some(source), frame)
    }

    pub fn epoch_in_lease(&self, epoch: u64) -> bool {
        (self.lease_start_epoch..=self.lease_epoch).contains(&epoch)
    }

    pub fn claim_revoked(&self, client: &str, id: uuid::Uuid) -> bool {
        self.revoked_claims
            .iter()
            .any(|(c, revoked)| c == client && *revoked == id)
    }

    fn advance_claim_epoch(&mut self) {
        self.lease_epoch += 1;
        self.revoked_claims.clear();
    }

    pub fn revoke_claim(&mut self, client: &str, id: uuid::Uuid) {
        if self.claim_revoked(client, id) {
            return;
        }
        if self.revoked_claims.len() == 32 {
            // Invalidate every outstanding claim in this epoch before forgetting any revocation.
            self.advance_claim_epoch();
        } else {
            self.revoked_claims.push((client.to_owned(), id));
        }
    }

    pub fn release_lease(&mut self) -> String {
        self.advance_claim_epoch();
        self.lease_start_epoch = self.lease_epoch;
        self.seen = None;
        self.poster = None;
        if let Some(dance) = self.dance.as_mut() {
            dance.poster = None;
        }
        let previous = std::mem::take(&mut self.lease);
        if let Some(id) = self.claim_id.take() {
            // Also reject reuse of the just-released ID with the new epoch in the response.
            self.revoked_claims.push((previous.clone(), id));
        }
        previous
    }
}

pub struct Inner {
    pub dir: PathBuf,
    pub tokens: Tokens,
    pub conf: Mutex<Settings>,
    pub config_changed: tokio::sync::watch::Sender<u64>,
    subtitle_revision: Mutex<(u64, Option<uuid::Uuid>)>,
    pub prompts: prompt_store::Store,
    pub view: Mutex<View>,
    pub screen: Mutex<Screen>,
    pub run: Mutex<Option<Arc<Run>>>,
    pub gate: tokio::sync::Mutex<()>,
    pub session_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub journal_writable: Mutex<bool>,
    pub http: reqwest::Client,
    pub model_http: reqwest::Client,
    pub quit: CancellationToken,
    pub voice_service: LocalModel,
    pub chat_service: LocalModel,
    pub obs_gate: tokio::sync::Mutex<()>,
    pub music_lookups: Arc<tokio::sync::Semaphore>,
    pub library_gate: tokio::sync::Mutex<()>,
    pub tracks: Catalog<crate::library::Track>,
    pub bgm: Catalog<crate::library::BgmTrack>,
    pub dances: Catalog<crate::dance::Clip>,
    pub sdk_gate: tokio::sync::OnceCell<bytes::Bytes>,
    pub seen: Mutex<VecDeque<String>>,
    pub stage_tx: tokio::sync::broadcast::Sender<Value>,
    pub media_version: Mutex<u64>,
    pub http_gate: tokio::sync::RwLock<()>,
    pub on_air: tokio::sync::RwLock<()>,
    pub dance_changed: tokio::sync::Notify,
    pub boot_id: String,
    pub boot_time: Instant,
}
pub type App = Arc<Inner>;
impl Inner {
    pub fn new(dir: PathBuf) -> Result<App> {
        config::prepare_dir(&dir)?;
        let (conf, legacy) = config::load_settings(&dir)?;
        let prompts = prompt_store::Store::new(&dir, &conf.prompt_profile, &legacy)?;
        let pending = dir.join("open-session.json").exists();
        let view = View {
            phase: if pending { "unconfirmed" } else { "idle" }.into(),
            message: if pending {
                "上次会话结束状态待核对"
            } else {
                "等待连线"
            }
            .into(),
            ..View::default()
        };
        let (stage_tx, _) = tokio::sync::broadcast::channel(128);
        Ok(Arc::new(Self {
            conf: Mutex::new(conf),
            config_changed: tokio::sync::watch::channel(0).0,
            subtitle_revision: Mutex::default(),
            prompts,
            tokens: Tokens::load(&dir)?,
            tracks: Catalog::new(dir.join("tracks.json")),
            bgm: Catalog::new(dir.join("bgm.json")),
            dances: Catalog::new(dir.join("dances.json")),
            voice_service: ModelService::Voice.local(&dir),
            chat_service: ModelService::Chat.local(&dir),
            dir,
            view: Mutex::new(view),
            screen: Mutex::new(Screen::default()),
            run: Mutex::new(None),
            gate: tokio::sync::Mutex::new(()),
            session_task: Mutex::new(None),
            journal_writable: Mutex::new(true),
            http: reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(8))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            // Health must reach the current loopback listener on a fresh connection.
            model_http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .pool_max_idle_per_host(0)
                .build()?,
            quit: CancellationToken::new(),
            obs_gate: tokio::sync::Mutex::new(()),
            music_lookups: Arc::new(tokio::sync::Semaphore::new(4)),
            library_gate: tokio::sync::Mutex::new(()),
            sdk_gate: tokio::sync::OnceCell::new(),
            seen: Mutex::new(VecDeque::new()),
            stage_tx,
            media_version: Default::default(),
            http_gate: Default::default(),
            on_air: Default::default(),
            dance_changed: Default::default(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            boot_time: Instant::now(),
        }))
    }
    pub fn notify_stage(&self, payload: Value) {
        let _ = self.stage_tx.send(payload);
    }
    pub fn is_dancing(&self) -> bool {
        lock(&self.screen).dance.is_some()
    }
    pub fn config(&self) -> Settings {
        lock(&self.conf).clone()
    }
    pub fn config_with_collector_generations(&self) -> (Settings, u64, u64) {
        let cfg = lock(&self.conf);
        let view = lock(&self.view);
        (cfg.clone(), view.douyin_generation, view.youtube_generation)
    }
    pub fn set_config(&self, settings: Settings) {
        self.commit_config(settings, None);
    }
    /// Read these tokens while holding conf (snapshot) or gate (writer).
    pub fn settings_revision(&self) -> Value {
        serde_json::json!({"boot": self.boot_id, "seq": *self.config_changed.borrow()})
    }
    pub fn subtitle_revision(&self) -> Value {
        let (seq, edit) = *lock(&self.subtitle_revision);
        serde_json::json!({"boot": self.boot_id, "seq": seq, "edit": edit})
    }
    pub fn commit_config(&self, settings: Settings, subtitle_edit: Option<uuid::Uuid>) {
        let mut cfg = lock(&self.conf);
        if subtitle_edit.is_some() || settings.subtitles != cfg.subtitles {
            // Even an explicit Off that already matches fences an On still in transit.
            let mut revision = lock(&self.subtitle_revision);
            revision.0 += 1;
            revision.1 = subtitle_edit;
        }
        let mut view = lock(&self.view);
        let platform_changed = cfg.live_platform != settings.live_platform;
        if platform_changed
            || cfg.douyin_room != settings.douyin_room
            || cfg.douyin_port != settings.douyin_port
            || cfg.douyin_program != settings.douyin_program
        {
            view.invalidate_douyin();
        }
        if platform_changed || cfg.youtube_video != settings.youtube_video {
            view.invalidate_youtube();
        }
        *cfg = settings;
        self.config_changed.send_modify(|v| *v += 1);
    }
    pub fn store_key(&self, name: &str, value: &str) -> Result<()> {
        // Publish the effective credential and its source generation together to readers.
        let _cfg = lock(&self.conf);
        config::store_key(name, value)?;
        match name {
            "douyin" => lock(&self.view).invalidate_douyin(),
            "youtube" => lock(&self.view).invalidate_youtube(),
            _ => {}
        }
        self.config_changed.send_modify(|v| *v += 1);
        Ok(())
    }
    pub fn phase(&self, phase: &str, message: &str) {
        let mut v = lock(&self.view);
        if phase != "live" {
            v.set_subtitle(String::new(), 0);
        }
        v.phase = phase.into();
        v.message = message.into();
    }
    pub fn event(&self, kind: impl Into<String>, msg: impl Into<String>) {
        lock(&self.view).push_event(kind.into(), msg.into(), None);
    }
    pub fn audience_event(
        &self,
        kind: String,
        author: &str,
        raw_text: String,
        gift: Option<(&str, u32)>,
    ) {
        let text = format!("{author} · {raw_text}");
        let mut v = lock(&self.view);
        let audience = AudienceMessage {
            seq: v.events_seq + 1,
            author: author.to_owned(),
            raw_text,
            gift: gift.map(|(name, count)| GiftDetails {
                gift_name: name.to_owned(),
                gift_count: count,
            }),
        };
        v.push_event(kind, text, Some(audience));
    }
    pub fn active(&self) -> anyhow::Result<Arc<Run>> {
        anyhow::ensure!(lock(&self.view).phase == "live", "请先建立数字人连线");
        lock(&self.run)
            .clone()
            .ok_or_else(|| anyhow::anyhow!("会话未就绪"))
    }
    pub fn snapshot(&self) -> View {
        let mut v = {
            let cfg = lock(&self.conf);
            let mut v = lock(&self.view).clone();
            v.collector_platform.clone_from(&cfg.live_platform);
            v.collector_room_configured = match cfg.live_platform.as_str() {
                "douyin" => !cfg.douyin_room.trim().is_empty(),
                "youtube" => {
                    v.youtube_key_configured = config::key("youtube").ok().map(|key| key.is_some());
                    !cfg.youtube_video.trim().is_empty()
                }
                _ => false,
            };
            v
        };
        if let Some(clock) = v.session_clock {
            clock.sample(&mut v);
        }
        if lock(&self.screen)
            .seen
            .is_none_or(|seen| seen.elapsed() > std::time::Duration::from_secs(12))
        {
            v.output.clear();
            v.bgm_status.clear();
        }
        let run = lock(&self.run).clone();
        if let Some(run) = run {
            v.pending = v.pending.saturating_add(lock(&run.dance_gifts).pending());
        }
        if v.subtitle_ttl_ms() == 0 {
            v.set_subtitle(String::new(), 0);
        }
        v
    }
    pub fn with_journal<T>(&self, write: impl FnOnce(&std::path::Path) -> Result<T>) -> Result<T> {
        let writable = lock(&self.journal_writable);
        anyhow::ensure!(*writable, "Vorela 正在退出");
        write(&self.dir.join("open-session.json"))
    }
}
