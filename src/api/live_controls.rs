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
    audience_mode: Option<String>,
    auto_welcome: Option<bool>,
    welcome_joins: Option<bool>,
    auto_thank_gifts: Option<bool>,
    auto_sing: Option<bool>,
    song_requests: Option<bool>,
}

async fn live_controls(State(app): S, Json(q): Json<LiveControlsUpdate>) -> Api<Json<Value>> {
    let _g = app.gate.lock().await;
    let mut cfg = app.config();
    if let Some(mode) = q.audience_mode {
        cfg.audience_mode = mode;
    }
    cfg.auto_welcome = q.auto_welcome.unwrap_or(cfg.auto_welcome);
    cfg.welcome_joins = q.welcome_joins.unwrap_or(cfg.welcome_joins);
    cfg.auto_thank_gifts = q.auto_thank_gifts.unwrap_or(cfg.auto_thank_gifts);
    cfg.auto_sing = q.auto_sing.unwrap_or(cfg.auto_sing);
    cfg.song_requests = q.song_requests.unwrap_or(cfg.song_requests);
    cfg.validate()?;
    config::write_json(&app.dir.join("settings.json"), &cfg)?;
    let _admission = Media::lock(&app);
    app.set_config(cfg);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{session::Run, state::Inner};
    use anyhow::Result;
    use reqwest::{Method, StatusCode};

    #[tokio::test]
    async fn live_patches_validate_and_merge_with_form_and_audio_edits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = Inner::new(dir.path().into())?;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(
            axum::serve(listener, crate::server::router(app.clone(), port)).into_future(),
        );
        let call = |method, path: &str, token: &str, body: Value| {
            app.http
                .request(method, format!("http://127.0.0.1:{port}/api/{path}"))
                .bearer_auth(token)
                .json(&body)
                .send()
        };
        let admin = &app.tokens.admin;
        let controls_for = |token, body| call(Method::POST, "live-controls", token, body);
        let edit_form = |body| call(Method::PATCH, "config", admin, body);
        *lock(&app.run) = Some(Run::new().0);
        app.phase("live", "");
        let controls = json!({"audience_mode":"reply", "auto_thank_gifts":false,
            "auto_welcome":false, "welcome_joins":false, "song_requests":true, "auto_sing":false});
        let forbidden = controls_for(&app.tokens.stage, controls.clone()).await?;
        assert_eq!(forbidden.status(), StatusCode::UNAUTHORIZED);
        controls_for(admin, controls.clone())
            .await?
            .error_for_status()?;
        let file = app.dir.join("settings.json");
        let saved: Value = config::read_json(&file)?;
        for (key, value) in controls.as_object().unwrap() {
            assert_eq!(&saved[key], value);
        }
        for invalid in [
            json!({"audience_mode":"invalid", "auto_welcome":true}),
            json!({"auto_sing":"false"}),
            json!({"max_minutes":10}),
        ] {
            assert!(
                controls_for(admin, invalid)
                    .await?
                    .status()
                    .is_client_error()
            );
        }
        let form = json!({"max_minutes":42});
        assert!(edit_form(form.clone()).await?.status().is_client_error());
        assert_eq!(config::read_json::<Value>(&file)?, saved);
        assert_eq!(json!(app.config()), saved);

        lock(&app.run).take();
        app.phase("idle", "");
        let (form, live, audio) = tokio::try_join!(
            edit_form(form),
            controls_for(admin, json!({"audience_mode":"read"})),
            call(Method::POST, "audio-live", admin, json!({"song_volume":37})),
        )?;
        for response in [form, live, audio] {
            response.error_for_status()?;
        }
        let saved: Value = config::read_json(&file)?;
        assert_eq!(json!(app.config()), saved);
        assert_eq!(saved["audience_mode"], "read");
        assert_eq!(saved["auto_thank_gifts"], false);
        assert_eq!(saved["max_minutes"], 42);
        assert_eq!(saved["song_volume"], 37);
        server.abort();
        Ok(())
    }
}
