use super::{Api, S, ok, save_settings, settings, update};
use crate::{
    config,
    media::{Media, Part},
    state::{App, lock},
};
use anyhow::Context;
use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/config",
            get(settings).put(update).patch(patch_settings),
        )
        .route("/api/audio-live", post(audio_live))
        .route("/api/live-controls", post(live_controls))
}

async fn patch_settings(State(app): S, Json(fields): Json<Map<String, Value>>) -> Api<Json<Value>> {
    let _g = app.gate.lock().await;
    let previous = app.config();
    let mut full = json!(&previous);
    for (key, value) in fields {
        full[key] = value;
    }
    let cfg = serde_json::from_value(full).context("设置字段无效")?;
    save_settings(&app, &previous, cfg).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LiveControlsUpdate {
    subtitles: Option<bool>,
}

async fn live_controls(State(app): S, Json(q): Json<LiveControlsUpdate>) -> Api<Json<Value>> {
    let _g = app.gate.lock().await;
    let mut cfg = app.config();
    if let Some(enabled) = q.subtitles
        && cfg.subtitles != enabled
    {
        cfg.subtitles = enabled;
        cfg.validate()?;
        config::write_json(&app.dir.join("settings.json"), &cfg)?;
        let mut media = Media::lock(&app);
        app.set_config(cfg);
        media.changed(&[Part::Subtitle]);
    }
    Ok(ok())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AudioLiveUpdate {
    #[serde(default)]
    song_audio_mode: Option<String>,
    #[serde(default)]
    song_sync_offset_ms: Option<u32>,
    #[serde(default)]
    song_volume: Option<u32>,
    #[serde(default)]
    bgm_volume: Option<u32>,
    #[serde(default)]
    bgm_duck_percent: Option<u32>,
}
pub(super) async fn audio_live(State(app): S, Json(q): Json<AudioLiveUpdate>) -> Api<Json<Value>> {
    let _g = app.gate.lock().await;
    let mut cfg = app.config();
    if let Some(m) = q.song_audio_mode {
        cfg.song_audio_mode = m;
    }
    if let Some(ms) = q.song_sync_offset_ms {
        cfg.song_sync_offset_ms = ms;
    }
    if let Some(v) = q.song_volume {
        cfg.song_volume = v;
    }
    if let Some(v) = q.bgm_volume {
        cfg.bgm_volume = v;
    }
    if let Some(v) = q.bgm_duck_percent {
        cfg.bgm_duck_percent = v;
    }
    cfg.validate()?;
    let song_vol = cfg.song_volume as f32 / 100.0;
    config::write_json(&app.dir.join("settings.json"), &cfg)?;
    let mut media = Media::lock(&app);
    app.set_config(cfg);
    if let Some(s) = lock(&app.screen).song.as_mut() {
        s.volume = song_vol;
    }
    media.changed(&[Part::Song, Part::Bgm]);
    Ok(ok())
}
