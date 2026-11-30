use crate::{
    config::now,
    state::{App, Screen, lock},
};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;
#[derive(Deserialize)]
pub struct Report {
    pub client: String,
    pub status: String,
    pub live_id: Option<String>,
    pub fps: Option<f64>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub rtc_supported: Option<bool>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub claim: bool,
    pub lease_epoch: Option<u64>,
    pub claim_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub bgm_status: Option<String>,
}

pub fn with_subtitle(app: &App, mut message: Value) -> Value {
    let enabled = lock(&app.conf).subtitles;
    let visible = enabled && !app.is_dancing();
    let view = lock(&app.view);
    let ttl = if visible && view.phase == "live" && !view.live_id.is_empty() {
        view.subtitle_ttl_ms()
    } else {
        0
    };
    message["live_id"] = view.live_id.as_str().into();
    message["subtitle"] = if ttl > 0 { view.subtitle.as_str() } else { "" }.into();
    message["subtitle_id"] = json!(view.subtitle_id.filter(|_| ttl > 0));
    message["subtitle_until"] = if ttl > 0 { view.subtitle_until } else { 0 }.into();
    message["subtitle_ttl_ms"] = ttl.into();
    message["subtitle_deadline_ms"] = if ttl > 0 {
        view.subtitle_deadline
            .map(|end| end.duration_since(app.boot_time).as_millis() as u64)
    } else {
        None
    }
    .into();
    message
}

pub fn bgm_snapshot(app: &App) -> Value {
    let cfg = app.config();
    let items = crate::library::bgm_list(app).unwrap_or_default();
    let (enabled, index, requested, revision, dancing) = {
        let s = lock(&app.screen);
        (
            s.bgm_enabled && (!items.is_empty() || s.requested_bgm.is_some()),
            if items.is_empty() {
                0
            } else {
                s.bgm_index % items.len()
            },
            s.requested_bgm.clone(),
            s.bgm_revision,
            s.dance.is_some(),
        )
    };
    let current = requested.as_ref().or(items.get(index));
    let (singing, voice_busy) = {
        let mut v = lock(&app.view);
        v.bgm_playing = enabled && !v.singing && !dancing;
        v.current_bgm = if enabled {
            current.map(|t| t.title.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        (v.singing, v.voice_busy)
    };
    json!({
        "enabled": enabled,
        "paused_for_song": singing,
        "paused_for_dance": dancing,
        "ducked": voice_busy && !singing,
        "volume": cfg.bgm_volume as f32 / 100.0,
        "duck_percent": cfg.bgm_duck_percent as f32 / 100.0,
        "revision": revision,
        "index": index,
        "online": current.is_some_and(|t| t.online.is_some()),
        "track_id": current.map(|t| t.id.to_string()),
        "title": current.map(|t| t.title.as_str()).unwrap_or(""),
        "queue": items.iter().map(|t| json!({"id": t.id.to_string(), "title": t.title})).collect::<Vec<_>>(),
    })
}
fn output_status(q: &Report) -> Result<&'static str> {
    Ok(match q.status.as_str() {
        "standby" => match q.rtc_supported {
            Some(true) => "舞台就绪 · WebRTC / H.264 可用",
            Some(false) => "舞台已连接，浏览器未通过 RTC 检测",
            None => "已连接，待播",
        },
        "joining" => "正在订阅",
        "waiting" => "等待远端画面",
        "playing" => "正在输出画面",
        "audio_blocked" => "浏览器等待允许播放",
        "sdk_error" => "RTC SDK 加载失败",
        "rtc_error" => "RTC 播放失败",
        "lost" => "远端画面中断",
        "released" => "",
        _ => anyhow::bail!("输出端状态无效"),
    })
}
fn record_output(app: &App, q: Report, status: &str, time: u64) -> String {
    let mut v = lock(&app.view);
    let current = q.live_id.as_deref() == Some(v.live_id.as_str()) && !v.live_id.is_empty();
    v.output = status.into();
    v.bgm_status = q.bgm_status.unwrap_or_default();
    if q.status == "playing" && current && q.width.unwrap_or(0) > 0 {
        if v.metrics.first_frame_ms.is_none() {
            v.metrics.first_frame_ms = Some(time.saturating_sub(v.started));
        }
        v.metrics.output_width = q.width;
        v.metrics.output_height = q.height;
        v.metrics.output_fps = q.fps.filter(|n| n.is_finite() && (0.0..=240.0).contains(n));
    }
    v.phase.clone()
}

enum LeaseUpdate {
    Denied,
    Renewed,
    Changed(String),
}

fn update_lease(screen: &mut Screen, q: &Report, time: Instant) -> LeaseUpdate {
    let same = screen.lease == q.client;
    let observed = q.lease_epoch == Some(screen.lease_epoch);
    let owner = same
        && match q.claim_id {
            Some(id) => screen.claim_id == Some(id),
            None => q
                .lease_epoch
                .is_some_and(|epoch| screen.epoch_in_lease(epoch)),
        };
    if q.status == "released" {
        // The caller can know the claim ID before learning its newly granted epoch.
        if owner {
            return LeaseUpdate::Changed(screen.release_lease());
        }
        if observed && let Some(id) = q.claim_id {
            screen.revoke_claim(&q.client, id);
        }
        return LeaseUpdate::Denied;
    }
    if q.claim || q.force {
        if !observed
            || (!screen.lease.is_empty() && !same && !q.force)
            || q.claim_id
                .is_some_and(|id| screen.claim_revoked(&q.client, id))
        {
            return LeaseUpdate::Denied;
        }
        let previous = screen.release_lease();
        screen.lease.clone_from(&q.client);
        screen.claim_id = Some(q.claim_id.unwrap_or_else(uuid::Uuid::new_v4));
        screen.seen = Some(time);
        return LeaseUpdate::Changed(previous);
    }
    if !owner {
        return LeaseUpdate::Denied;
    }
    screen.seen = Some(time);
    LeaseUpdate::Renewed
}

pub fn heartbeat(app: &App, q: Report) -> Result<Value> {
    ensure!(
        q.client.len() >= 16 && q.client.len() <= 80,
        "输出端标识无效"
    );
    let status = output_status(&q)?;
    let mut media = crate::media::Media::lock(app);
    let time = now();
    let instant = Instant::now();
    crate::dance::expire(app, &mut media, instant);
    let released = q.status == "released";
    let (change, claim_id) = {
        let mut s = lock(&app.screen);
        let change = update_lease(&mut s, &q, instant);
        if matches!(change, LeaseUpdate::Denied) {
            return Ok(
                json!({"owner":false, "available":s.lease.is_empty(), "lease_epoch":s.lease_epoch,
                "media_version":media.version(), "boot_id":app.boot_id}),
            );
        }
        (change, s.claim_id)
    };
    if let LeaseUpdate::Changed(old) = change {
        media.lease_changed(&old);
        if !old.is_empty() {
            crate::dance::settle(app, &mut media, Some("舞台已释放或切换，已结束舞蹈"));
        }
    }
    let (rtc, check, song, dance) = {
        let s = lock(&app.screen);
        (
            s.rtc.clone(),
            s.tone
                .as_ref()
                .filter(|t| t.until >= time && !t.played && s.rtc.is_none())
                .map(|t| t.id.clone()),
            s.song.clone(),
            s.dance.clone(),
        )
    };
    let phase = record_output(app, q, status, time);
    let bgm = bgm_snapshot(app);
    Ok(media.stamped(with_subtitle(
        app,
        json!({
            "owner": !released, "claim_id":claim_id, "available":released,
            "server_time_ms": app.boot_time.elapsed().as_nanos().div_ceil(1_000_000) as u64,
            "check": check,
            "rtc": rtc,
            "phase": phase,
            "song": song.map(|s| s.snapshot(instant)),
            "dance": dance.map(|d| d.snapshot(instant)),
            "bgm": bgm,
        }),
    )))
}
