use crate::{
    api::Problem,
    audio, config,
    media::{Media, Part},
    state::{App, lock},
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{
    Value, json,
    value::{RawValue, to_raw_value},
};
use std::io::Write;
use std::{path::PathBuf, time::Duration};
use tokio::time::Instant;
use tower_http::services::ServeFile;
use uuid::Uuid;

pub(crate) mod gifts;
pub use gifts::{DanceGifts, buffer_gift};

#[derive(Clone, Deserialize, Serialize)]
pub struct Clip {
    id: Uuid,
    title: String,
    ext: String,
    // Keep legacy metadata intact when editing other entries in the catalog.
    #[serde(default)]
    duration: Box<RawValue>,
}

impl Clip {
    fn playable_duration(&self) -> Option<Duration> {
        serde_json::from_str(self.duration.get())
            .ok()
            .and_then(clip_duration)
    }
}

#[derive(Clone, Serialize)]
pub struct Playback {
    pub id: Uuid,
    #[serde(skip)]
    pub poster: Option<(u64, bytes::Bytes)>,
    clip: Clip,
    started: Option<u64>,
    #[serde(skip)]
    requested_at: Instant,
    #[serde(skip)]
    started_at: Option<Instant>,
}

impl Playback {
    pub fn snapshot(&self, now: Instant) -> Value {
        let mut value = json!(self);
        value["elapsed_ms"] = self
            .started_at
            .map_or(0, |start| {
                now.saturating_duration_since(start).as_millis() as u64
            })
            .into();
        value
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/dances", get(list).delete(clear))
        .route("/api/dances/import/{name}", put(import))
        .route("/api/dances/{id}", post(play).delete(remove))
        .route("/api/dances/stop/{id}", post(stop))
        .route("/api/stage/dance/{id}", post(report))
        .route("/dance-video/{id}", get(video))
}

const MAX_CLIP_SECONDS: f64 = 86_400.0;

fn clip_duration(seconds: f64) -> Option<Duration> {
    if !(seconds > 0.0 && seconds <= MAX_CLIP_SECONDS) {
        return None;
    }
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|time| !time.is_zero())
}

fn catalog(app: &App) -> Result<Vec<Clip>> {
    let path = app.dir.join("dances.json");
    if path.exists() {
        config::read_json(&path)
    } else {
        Ok(Vec::new())
    }
}
fn media_path(app: &App, clip: &Clip) -> PathBuf {
    app.dir
        .join("dances")
        .join(format!("{}.{}", clip.id, clip.ext))
}
async fn list(State(app): State<App>) -> Result<Json<Vec<Clip>>, Problem> {
    Ok(Json(catalog(&app)?))
}

async fn duration(path: &std::path::Path) -> Result<f64> {
    let exe = audio::ffmpeg()
        .context("请先安装 FFmpeg")?
        .with_file_name("ffprobe");
    let probe = tokio::process::Command::new(exe)
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "mov,matroska,webm",
            "-select_streams",
            "V:0",
            "-show_entries",
            "stream=width,height:format=duration",
            "-of",
            "json",
        ])
        .arg(path)
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(30), probe).await??;
    ensure!(out.status.success(), "无法读取舞蹈视频");
    probe_duration(&serde_json::from_slice(&out.stdout)?)
}

fn probe_duration(v: &Value) -> Result<f64> {
    ensure!(
        v.pointer("/streams/0/width")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0,
        "文件缺少视频轨道"
    );
    let secs: f64 = v
        .pointer("/format/duration")
        .and_then(Value::as_str)
        .context("无法读取视频时长")?
        .parse()?;
    ensure!(
        clip_duration(secs).is_some(),
        "舞蹈视频时长须大于 0 秒且不超过 24 小时"
    );
    Ok(secs)
}

async fn import(
    State(app): State<App>,
    Path(name): Path<String>,
    body: Body,
) -> Result<Json<Clip>, Problem> {
    Ok(Json(save(&app, &name, body).await?))
}
async fn save(app: &App, name: &str, body: Body) -> Result<Clip> {
    let (title, ext) = name
        .rsplit_once('.')
        .context("请选择 MP4、MOV 或 WebM 视频")?;
    let ext = ext.to_ascii_lowercase();
    ensure!(
        matches!(ext.as_str(), "mp4" | "mov" | "webm"),
        "请选择 MP4、MOV 或 WebM 视频"
    );
    ensure!(
        !title.trim().is_empty() && title.len() <= 512 && !title.chars().any(char::is_control),
        "视频名称无效"
    );
    let dir = app.dir.join("dances");
    config::prepare_dir(&dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    let mut size = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        size += bytes.len();
        ensure!(size <= 1024 * 1024 * 1024, "单个舞蹈视频不能超过 1 GiB");
        temp.write_all(&bytes)?;
    }
    temp.flush()?;
    let clip = Clip {
        id: Uuid::new_v4(),
        title: title.trim().into(),
        ext,
        duration: to_raw_value(&duration(temp.path()).await?)?,
    };
    let _guard = app.library_gate.lock().await;
    let mut clips = catalog(app)?;
    let dest = media_path(app, &clip);
    temp.persist(&dest)?;
    clips.push(clip.clone());
    if let Err(e) = config::write_json(&app.dir.join("dances.json"), &clips) {
        let _ = std::fs::remove_file(dest);
        return Err(e);
    }
    Ok(clip)
}

async fn remove(State(app): State<App>, Path(id): Path<Uuid>) -> Result<Json<Value>, Problem> {
    delete_clips(&app, Some(id)).await?;
    Ok(Json(json!({"ok":true})))
}

async fn clear(State(app): State<App>) -> Result<Json<Value>, Problem> {
    let removed = delete_clips(&app, None).await?;
    Ok(Json(json!({"ok":true, "removed":removed})))
}

async fn delete_clips(app: &App, id: Option<Uuid>) -> Result<usize> {
    let _guard = app.library_gate.lock().await;
    let mut clips = catalog(app)?;
    ensure!(
        !lock(&app.screen)
            .dance
            .as_ref()
            .is_some_and(|d| id.is_none_or(|id| d.clip.id == id)),
        "请先结束舞蹈播放"
    );
    let removed = if let Some(id) = id {
        let index = clips
            .iter()
            .position(|c| c.id == id)
            .context("舞蹈视频不存在")?;
        vec![clips.remove(index)]
    } else {
        std::mem::take(&mut clips)
    };
    config::write_json(&app.dir.join("dances.json"), &clips)?;
    for clip in &removed {
        let _ = std::fs::remove_file(media_path(app, clip));
    }
    Ok(removed.len())
}

async fn play(State(app): State<App>, Path(id): Path<Uuid>) -> Result<Json<Value>, Problem> {
    let _guard = app.library_gate.lock().await;
    let clip = catalog(&app)?
        .into_iter()
        .find(|c| c.id == id)
        .context("舞蹈视频不存在")?;
    if clip.playable_duration().is_none() {
        return Err(anyhow::anyhow!(
            "舞蹈《{}》的时长无效，须大于 0 秒且不超过 24 小时",
            clip.title
        )
        .into());
    }
    let dance = Playback {
        id: Uuid::new_v4(),
        clip,
        started: None,
        requested_at: Instant::now(),
        started_at: None,
        poster: None,
    };
    // A wire write already admitted finishes before dance becomes visible.
    let _air = app.on_air.write().await;
    let mut media = Media::lock(&app);
    expire(&app, &mut media, Instant::now());
    {
        let mut s = lock(&app.screen);
        if lock(&app.run)
            .as_ref()
            .is_some_and(|r| r.singing.load(std::sync::atomic::Ordering::SeqCst))
        {
            return Err(anyhow::anyhow!("正在演唱，请先打断播出再播放舞蹈").into());
        }
        if s.lease.is_empty() || s.seen.is_none_or(|seen| seen.elapsed() >= LEASE) {
            return Err(anyhow::anyhow!("请先打开舞台").into());
        }
        let replaced = s.dance.replace(dance).is_some();
        drop(s);
        if replaced {
            gifts::settle(&app);
        }
    }
    media.changed(&[Part::Dance, Part::Bgm]);
    app.dance_changed.notify_waiters();
    Ok(Json(json!({"ok":true})))
}

pub const LEASE: Duration = Duration::from_secs(10);
const LOAD: Duration = Duration::from_secs(30);
const END_GRACE: Duration = Duration::from_secs(10);

// Called with the media transaction held. Every terminal path settles this playback once.
pub fn settle(app: &App, media: &mut Media<'_>, reason: Option<&str>) {
    if lock(&app.screen).dance.take().is_none() {
        return;
    }
    gifts::settle(app);
    media.changed(&[Part::Dance, Part::Bgm]);
    if let Some(reason) = reason {
        app.event("舞蹈视频", reason);
    }
    app.dance_changed.notify_waiters();
}

pub fn expire(app: &App, media: &mut Media<'_>, now: Instant) {
    let expired = {
        let mut screen = lock(&app.screen);
        if !screen.lease.is_empty()
            && screen
                .seen
                .is_none_or(|seen| now.saturating_duration_since(seen) >= LEASE)
        {
            Some(screen.release_lease())
        } else {
            None
        }
    };
    if let Some(owner) = expired {
        media.lease_changed(&owner);
    }
    let reason = {
        let s = lock(&app.screen);
        let Some(d) = &s.dance else { return };
        if s.lease.is_empty() {
            Some("舞台连接已过期，已结束舞蹈")
        } else {
            match (d.clip.playable_duration(), d.started_at) {
                (None, _) => Some("舞蹈时长无效，已结束舞蹈"),
                (Some(duration), Some(start)) => (now.saturating_duration_since(start)
                    >= duration + END_GRACE)
                    .then_some("舞蹈播放超时，已结束舞蹈"),
                (Some(_), None) => (now.saturating_duration_since(d.requested_at) >= LOAD)
                    .then_some("舞蹈加载超时，已结束舞蹈"),
            }
        }
    };
    if reason.is_some() {
        settle(app, media, reason);
    }
}

pub async fn watch(app: App) {
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = app.quit.cancelled() => break,
            _ = tick.tick() => expire(&app, &mut Media::lock(&app), Instant::now()),
        }
    }
}

async fn stop(State(app): State<App>, Path(id): Path<Uuid>) -> Json<Value> {
    update_playback(&app, id, None, "ended");
    Json(json!({"ok":true}))
}

#[derive(Deserialize)]
struct Receipt {
    client: String,
    state: String,
}
async fn report(
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(q): Json<Receipt>,
) -> Json<Value> {
    update_playback(&app, id, Some(&q.client), &q.state);
    Json(json!({"ok":true}))
}

fn update_playback(app: &App, id: Uuid, client: Option<&str>, state: &str) {
    let mut media = Media::lock(app);
    expire(app, &mut media, Instant::now());
    let failed_title = {
        let mut s = lock(&app.screen);
        if client.is_some_and(|c| c != s.lease) {
            return;
        }
        let Some(d) = s.dance.as_mut().filter(|d| d.id == id) else {
            return;
        };
        match state {
            "playing" if d.started_at.is_none() => {
                d.started = Some(config::now());
                d.started_at = Some(Instant::now());
                drop(s);
                media.changed(&[Part::Dance, Part::Bgm]);
                return;
            }
            "ended" => None,
            "error" => Some(format!("视频播放失败 · {}", d.clip.title)),
            _ => return,
        }
    };
    settle(app, &mut media, failed_title.as_deref());
}

async fn video(State(app): State<App>, Path(id): Path<Uuid>, req: Request<Body>) -> Response {
    let clip = lock(&app.screen)
        .dance
        .as_ref()
        .filter(|d| d.id == id)
        .map(|d| d.clip.clone());
    let Some(clip) = clip else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match ServeFile::new(media_path(&app, &clip)).try_call(req).await {
        Ok(response) => response.into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests;
