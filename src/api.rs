mod bgm_control;
mod github_star;
mod live_controls;
mod reply;
mod start;
use crate::{
    audience, audio,
    config::{self, Settings},
    output, prompt_store, services, session,
    speech::{self, Job},
    state::{App, lock},
    vidu, wire,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get, post, put},
};
use bgm_control::{bgm_control, stage_bgm_next};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};

const SPEECH_LIMIT: usize = 600;
const ACTION_LIMIT: usize = 500;

#[derive(Debug)]
pub struct Problem(anyhow::Error);
impl From<anyhow::Error> for Problem {
    fn from(e: anyhow::Error) -> Self {
        Self(e)
    }
}
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":self.0.to_string()})),
        )
            .into_response()
    }
}
type Api<T> = std::result::Result<T, Problem>;
type S = State<App>;
fn ok() -> Json<Value> {
    Json(json!({"ok":true}))
}
fn asset(mime: &'static str, b: impl Into<axum::body::Body>) -> Response {
    let mut r = Response::new(b.into());
    r.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    r
}
fn busy(app: &App) -> Result<()> {
    ensure!(lock(&app.run).is_none(), "请先结束当前连线再修改设置");
    Ok(())
}
pub fn routes() -> Router<App> {
    let audience_inputs = Router::new()
        .route("/api/ingest", post(incoming))
        .route("/api/simulate", post(simulate))
        .layer(DefaultBodyLimit::max(16 * 1024));
    let audio_uploads = Router::new()
        .route(
            "/api/tracks/{value}",
            put(track_add).delete(track_remove).post(track_play),
        )
        .route("/api/bgm/{value}", put(bgm_add).delete(bgm_remove))
        .route("/api/media", post(media))
        .layer(DefaultBodyLimit::max(audio::MAX_AUDIO));

    Router::new()
        .route("/api/status", get(status))
        .route("/api/obs", post(obs_setup))
        .route("/api/obs/app", get(obs_app).post(obs_open))
        .route(
            "/api/obs/stream",
            get(obs_stream).put(obs_stream_set).post(obs_live),
        )
        .route("/api/tracks", get(tracks).delete(tracks_clear))
        .route("/api/tracks/{id}/audio", get(track_audio))
        .route("/api/tracks/{id}/wav", get(track_wav))
        .route("/api/bgm", get(bgm_tracks).delete(bgm_clear))
        .route("/api/bgm/{id}/audio", get(bgm_audio))
        .route("/api/bgm/{id}/wav", get(bgm_wav))
        .route(
            "/api/bgm/online/account/{provider}",
            get(crate::music::account::status)
                .put(crate::music::account::save)
                .delete(crate::music::account::clear),
        )
        .route("/api/bgm/online/search", post(crate::bgm::search))
        .route("/api/bgm/online/import", post(crate::bgm::import))
        .route("/api/bgm/online/request", post(crate::bgm::request))
        .route("/api/bgm/control", post(bgm_control))
        .route("/api/stage/events", get(stage_events))
        .route("/api/stage/track/{id}", get(track_audio))
        .route("/api/stage/track/{id}/wav", get(track_wav))
        .route("/api/stage/bgm/{id}", get(bgm_audio))
        .route("/api/stage/bgm/{id}/wav", get(bgm_wav))
        .route("/api/stage/bgm/next", post(stage_bgm_next))
        .route("/api/choreo", post(choreo))
        .route("/api/soundcheck", post(soundcheck))
        .route("/api/test-audio/{id}", get(test_audio))
        .route("/api/test-audio/{id}/{client}", post(test_receipt))
        .route("/api/balance", get(balance))
        .route(
            "/api/prompts/{id}/{language}",
            get(prompt_document).put(save_prompt),
        )
        .route("/api/key/{name}", put(secret))
        .route("/api/avatar", get(avatar).put(upload).delete(remove))
        .route("/api/start", post(start::handle))
        .route("/api/stop", post(stop))
        .route("/api/recover", post(recover))
        .route("/api/command", post(command))
        .route("/api/reference/{kind}", post(reference))
        .route("/api/preview", post(preview))
        .route("/api/voice", model_service(services::ModelService::Voice))
        .route("/api/model", model_service(services::ModelService::Chat))
        .route("/api/preview/reply", post(reply::preview))
        .route("/api/access", get(access))
        .route("/api/frame/{client}/{id}", put(frame))
        .route("/api/monitor", get(monitor))
        .route("/api/output", post(screen))
        .route("/api/events/clear", post(events_clear))
        .route("/api/recording", post(recording))
        .route("/api/quit", post(quit))
        .route("/sdk/trtc.js", get(sdk))
        .merge(github_star::routes())
        .merge(live_controls::routes())
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
        .merge(audience_inputs)
        .merge(audio_uploads)
        .merge(crate::dance::routes())
}
async fn status(State(app): S) -> Json<Value> {
    let view = app.snapshot();
    let mut v = json!(&view);
    if let Some(seconds) = view.metrics.billed_seconds.filter(|s| *s > (1 << 53) - 1) {
        v["metrics"]["billed_seconds_exact"] = json!(seconds.to_string());
    }
    {
        let cfg = lock(&app.conf);
        v["live_controls"] = json!({
            "audience_mode": cfg.audience_mode,
            "auto_welcome": cfg.auto_welcome,
            "welcome_joins": cfg.welcome_joins,
            "auto_thank_gifts": cfg.auto_thank_gifts,
            "auto_sing": cfg.auto_sing,
            "song_requests": cfg.song_requests,
            "subtitles": cfg.subtitles,
        });
        v["settings_revision"] = app.settings_revision();
        v["subtitle_revision"] = app.subtitle_revision();
        v["choreo_available"] = (!cfg.actions.is_empty()).into();
    }
    let s = lock(&app.screen);
    let (source, frame) = s.monitor(&view.live_id);
    v["boot_id"] = json!(app.boot_id);
    v["monitor_seq"] = json!(frame.map_or(0, |f| f.seq));
    v["monitor_source"] = json!(source);
    v["bgm_requests"] = json!(s.bgm_requests.iter().map(|t| &t.title).collect::<Vec<_>>());
    v["dance"] = json!(
        s.dance
            .as_ref()
            .map(|d| d.snapshot(tokio::time::Instant::now()))
    );
    v["bgm_requested"] = json!(s.requested_bgm.is_some());
    Json(v)
}
async fn settings(State(app): S) -> Api<Json<Value>> {
    let (saved, keys, douyin_generation, youtube_generation, subtitle_revision) = {
        let cfg = lock(&app.conf);
        let mut keys = serde_json::Map::new();
        let mut secrets = config::Keys::default();
        for n in config::KEY_NAMES {
            keys.insert(n.into(), json!(secrets.get(n)?.is_some()));
        }
        // Keep the settings and their preconditions in the same snapshot.
        let mut saved = json!(&*cfg);
        saved["revision"] = app.settings_revision();
        let view = lock(&app.view);
        (
            saved,
            keys,
            view.douyin_generation,
            view.youtube_generation,
            app.subtitle_revision(),
        )
    };
    Ok(Json(
        json!({"settings":saved,"boot_id":app.boot_id,"douyin_generation":douyin_generation,
        "youtube_generation":youtube_generation,"subtitle_revision":subtitle_revision,
        "keys":keys,"avatar":app.dir.join("avatar.image").is_file(),
        "ffmpeg":audio::ffmpeg().is_some(),"unconfirmed":app.dir.join("open-session.json").is_file(),"data_dir":app.dir}),
    ))
}
// Both the replacement and the field patch hold app.gate through this commit.
async fn save_settings(
    app: &App,
    previous: &Settings,
    c: Settings,
    subtitle_edit: bool,
) -> Api<Json<Value>> {
    use crate::media::{Media, Part};
    busy(app)?;
    c.validate()?;
    let lang_changed = previous.live_language != c.live_language;
    if previous.prompt_profile != c.prompt_profile {
        app.prompts.prepare(&c.prompt_profile, None)?;
    }
    if lang_changed {
        services::ModelService::Voice.stop(app).await?;
    }
    config::write_json(&app.dir.join("settings.json"), &c)?;
    {
        let mut media = Media::lock(app);
        let subtitles_changed = previous.subtitles != c.subtitles;
        app.commit_config(c, subtitle_edit.then(uuid::Uuid::new_v4));
        media.changed(if subtitles_changed {
            &[Part::Bgm, Part::Subtitle]
        } else {
            &[Part::Bgm]
        });
    }
    Ok(ok())
}

fn profile_language(app: &App, id: &str, language: &str) -> Result<bool> {
    ensure!(
        lock(&app.conf).prompt_profile == id,
        "当前话术档案已切换，请重新加载设置"
    );
    match language {
        "zh" => Ok(false),
        "en" => Ok(true),
        _ => anyhow::bail!("话术档案语言无效"),
    }
}

async fn prompt_document(
    State(app): S,
    Path((id, language)): Path<(String, String)>,
) -> Api<Json<prompt_store::Document>> {
    let english = profile_language(&app, &id, &language)?;
    Ok(Json(app.prompts.document(&id, english)?))
}

async fn save_prompt(
    State(app): S,
    Path((id, language)): Path<(String, String)>,
    Json(edit): Json<prompt_store::Edit>,
) -> Api<Json<prompt_store::Document>> {
    let _guard = app.gate.lock().await;
    let english = profile_language(&app, &id, &language)?;
    Ok(Json(app.prompts.save(&id, english, edit)?))
}
#[derive(Deserialize)]
struct Secret {
    value: String,
}
async fn secret(State(app): S, Path(n): Path<String>, Json(v): Json<Secret>) -> Api<Json<Value>> {
    let _g = app.gate.lock().await;
    busy(&app)?;
    app.store_key(&n, &v.value)?;
    Ok(ok())
}
async fn upload(State(app): S, b: Bytes) -> Api<Json<Value>> {
    let _g = app.gate.lock().await;
    busy(&app)?;
    config::image_type(&b)?;
    config::atomic_async(app.dir.join("avatar.image"), b).await?;
    Ok(ok())
}
async fn remove(State(app): S) -> Api<Json<Value>> {
    // An OS unlink can outlive its awaiting request. Keep both permits until it finishes.
    tokio::spawn(async move {
        let _g = app.gate.lock().await;
        let _request = app.http_gate.try_read().context("Vorela 正在退出")?;
        ensure!(!app.quit.is_cancelled(), "Vorela 正在退出");
        busy(&app)?;
        match tokio::fs::remove_file(app.dir.join("avatar.image")).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("无法移除角色图"),
        }
    })
    .await
    .context("无法移除角色图")??;
    Ok(ok())
}
async fn avatar(State(app): S) -> Api<Response> {
    let b = match config::read_avatar(&app.dir).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        Err(e) => return Err(anyhow::Error::new(e).context("无法读取角色图").into()),
    };
    Ok(asset(config::image_type(&b)?, b))
}
async fn events_clear(State(app): S) -> Api<Json<Value>> {
    lock(&app.view).clear_events();
    lock(&app.seen).clear();
    Ok(ok())
}
async fn stop(State(app): S) -> Api<Json<Value>> {
    session::stop(&app)?;
    Ok(ok())
}
#[derive(Deserialize)]
struct Recovery {
    #[serde(default)]
    operator_confirmed: bool,
}
async fn recover(State(app): S, Json(q): Json<Recovery>) -> Api<Json<Value>> {
    session::recover(&app, q.operator_confirmed).await?;
    Ok(ok())
}
#[derive(Deserialize)]
struct Act {
    kind: String,
    #[serde(default)]
    text: String,
    viewer: Option<String>,
}
fn text(s: &str, max: usize) -> Result<String> {
    let v = s.trim();
    ensure!(
        !v.is_empty() && v.chars().count() <= max,
        "请输入 1 至 {max} 字"
    );
    Ok(v.to_owned())
}
async fn command(State(app): S, Json(c): Json<Act>) -> Api<Json<Value>> {
    match c.kind.as_str() {
        "say" => speech::enqueue(&app, Job::Speak(text(&c.text, SPEECH_LIMIT)?))?,
        "reply" => speech::enqueue(
            &app,
            Job::Reply(reply::chat(&app, &c.text, c.viewer.as_deref())?),
        )?,
        "action" => {
            let s = text(&c.text, ACTION_LIMIT)?;
            let run = app.active()?;
            crate::choreo::hold(&app, &run);
            session::signal(&app, 9, wire::text_msg(&s))?;
            app.event("动作", s);
        }
        "interrupt" => {
            speech::interrupt(&app)?;
            app.event("播出", "操作员打断播出");
        }
        "reset" => {
            session::signal(&app, 15, json!({}))?;
            app.event("动作", "请求姿态复位");
        }
        "remove_reference" => {
            session::signal(&app, 11, json!({"prompt_operation":{"op_type":"remove"}}))?
        }
        _ => return Err(anyhow::anyhow!("未知操作").into()),
    }
    Ok(ok())
}
async fn reference(State(app): S, Path(kind): Path<String>, b: Bytes) -> Api<Json<Value>> {
    if !["object", "garment", "background"].contains(&kind.as_str()) {
        return Err(anyhow::anyhow!("参考图类型无效").into());
    }
    let im = json!({"image_uri":config::image_uri(&b)?,"image_id":uuid::Uuid::new_v4().to_string(),"kind":kind});
    session::signal(
        &app,
        11,
        json!({"prompt_operation":{"op_type":"switch","images":[im]}}),
    )?;
    Ok(ok())
}
#[derive(Deserialize)]
struct Words {
    text: String,
}
async fn preview(State(app): S, Json(q): Json<Words>) -> Api<Response> {
    let line = text(&q.text, SPEECH_LIMIT)?;
    let pcm = audio::synth(&app.http, &app.config(), &line).await?;
    Ok(asset("audio/wav", audio::wav(&pcm)))
}
async fn media(State(app): S, b: Bytes) -> Api<Json<Value>> {
    let run = app.active()?;
    let epoch = *run.epoch.borrow();
    let pcm = audio::decode(&b).await?;
    speech::enqueue_decoded(&app, &run, epoch, pcm)?;
    Ok(ok())
}
fn model_service(service: services::ModelService) -> MethodRouter<App> {
    get(move |State(app): S| async move { Json(service.status(&app).await) })
        .post(move |State(app): S, body: Bytes| async move {
            let options = if matches!(service, services::ModelService::Voice) && !body.is_empty() {
                let options: services::VoiceDownload =
                    serde_json::from_slice(&body).context("语音模型下载参数无效")?;
                options.validate()?;
                options
            } else {
                Default::default()
            };
            service_message(service.launch(&app, options).await)
        })
        .delete(move |State(app): S| async move { service_message(service.stop_user(&app).await) })
}
fn service_message(message: Result<&str>) -> Api<Json<Value>> {
    Ok(Json(json!({"message": message?})))
}
async fn access(State(app): S) -> Json<Value> {
    Json(json!({"stage":app.tokens.stage,"ingest":app.tokens.ingest}))
}
async fn screen(State(app): S, Json(q): Json<output::Report>) -> Api<Json<Value>> {
    Ok(Json(output::heartbeat(&app, q)?))
}
async fn incoming(State(app): S, Json(q): Json<audience::Incoming>) -> Api<Json<Value>> {
    Ok(Json(json!({"accepted":audience::receive(&app,q,"local")?})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SimulatedEvent {
    #[serde(default)]
    platform: Option<String>,
    kind: String,
    author: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    gift_name: Option<String>,
    #[serde(default)]
    gift_count: Option<u32>,
}
async fn simulate(State(app): S, Json(q): Json<SimulatedEvent>) -> Api<Json<Value>> {
    let gift = q.kind.trim() == "gift";
    let event = audience::Incoming {
        id: format!("sim-{}", uuid::Uuid::new_v4()),
        author: q.author,
        viewer_id: None,
        text: q.text,
        gift,
        kind: Some(q.kind),
        platform: q.platform,
        gift_name: q.gift_name,
        gift_count: q.gift_count,
    };
    Ok(Json(
        json!({"accepted":audience::receive(&app,event,"simulate")?}),
    ))
}
#[derive(Deserialize)]
struct Recording {
    id: String,
}
async fn recording(State(app): S, Json(q): Json<Recording>) -> Api<Json<Value>> {
    let k = config::key("vidu")?.context("请填写 Vidu 密钥")?;
    Ok(Json(vidu::query(&app, &k, &q.id, true).await?))
}
async fn quit(State(app): S) -> Api<Json<Value>> {
    app.quit.cancel();
    Ok(ok())
}
async fn sdk(State(app): S, headers: axum::http::HeaderMap) -> Api<Response> {
    static TAG: std::sync::LazyLock<HeaderValue> = std::sync::LazyLock::new(|| {
        HeaderValue::try_from(format!(r#""sha384-{}""#, services::SDK_HASH)).unwrap()
    });
    let bytes = services::sdk(&app).await?;
    if let Some(response) = crate::server::revalidate(&headers, &TAG) {
        return Ok(response);
    }
    let response = asset("text/javascript; charset=utf-8", bytes);
    Ok(crate::server::with_etag(response, &TAG))
}

async fn frame(
    State(app): S,
    Path((client, id)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    b: Bytes,
) -> Api<Json<Value>> {
    if b.len() > 180_000 || !b.starts_with(&[255, 216, 255]) {
        return Err(anyhow::anyhow!("监看帧无效").into());
    }
    let current = lock(&app.view).live_id.clone();
    let claim = headers
        .get("x-stage-claim-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| uuid::Uuid::parse_str(v).ok())
        .context("输出端已切换")?;
    let mut sc = lock(&app.screen);
    if sc.lease != client
        || sc.claim_id != Some(claim)
        || sc
            .seen
            .is_none_or(|seen| seen.elapsed() >= crate::dance::LEASE)
    {
        return Err(anyhow::anyhow!("输出端已切换").into());
    }
    let seq = sc.monitor_seq + 1;
    let poster = |source| {
        Some(crate::state::MonitorFrame {
            seq,
            source,
            at: tokio::time::Instant::now(),
            bytes: b,
        })
    };
    if let Some(d) = sc
        .dance
        .as_mut()
        .filter(|d| Some(d.id) == uuid::Uuid::parse_str(&id).ok())
    {
        d.poster = poster(crate::state::MonitorFrame::dance_source(claim, d.id));
        // Returning from this dance must not redisplay an older RTC frame.
        sc.poster = None;
    } else if sc.rtc.is_some() && current == id {
        sc.poster = poster(crate::state::MonitorFrame::rtc_source(claim, &id));
    } else {
        return Err(anyhow::anyhow!("输出端已切换").into());
    }
    sc.monitor_seq = seq;
    Ok(ok())
}
async fn monitor(State(app): S) -> Response {
    let live_id = lock(&app.view).live_id.clone();
    let sc = lock(&app.screen);
    let (source, frame) = sc.monitor(&live_id);
    let mut response = if let Some(frame) = frame {
        let mut response = asset("image/jpeg", frame.bytes.clone());
        response
            .headers_mut()
            .insert("x-monitor-seq", frame.seq.into());
        response
    } else {
        StatusCode::NO_CONTENT.into_response()
    };
    if let Some(source) = source.and_then(|id| HeaderValue::try_from(id).ok()) {
        response.headers_mut().insert("x-monitor-source", source);
    }
    response
}

async fn balance(State(app): S) -> Api<Json<Value>> {
    Ok(Json(vidu::balance(&app).await?))
}

#[derive(Deserialize)]
struct Obs {
    port: u16,
    /// Empty means the password saved after the last successful connection.
    #[serde(default)]
    password: String,
}
impl Obs {
    fn password(&self) -> Result<String> {
        if self.password.is_empty() {
            return Ok(config::key("obs")?.unwrap_or_default());
        }
        Ok(self.password.clone())
    }
    /// Keeps a port and password that just worked, so later calls can omit them.
    async fn remember(&self, app: &App) -> Result<()> {
        let new_password =
            !self.password.is_empty() && config::key("obs")?.as_deref() != Some(&self.password);
        let new_port = app.config().obs_port != self.port;
        if !new_password && !new_port {
            return Ok(());
        }
        let _g = app.gate.lock().await;
        if new_password {
            app.store_key("obs", &self.password)?;
        }
        if new_port {
            let mut c = app.config();
            c.obs_port = self.port;
            config::write_json(&app.dir.join("settings.json"), &c)?;
            app.set_config(c);
        }
        Ok(())
    }
}
async fn obs_setup(
    State(app): S,
    h: axum::http::HeaderMap,
    Json(q): Json<Obs>,
) -> Api<Json<Value>> {
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .context("缺少本机地址")?;
    let r = crate::obs::setup(&app, q.port, &q.password()?, host).await?;
    q.remember(&app).await?;
    Ok(Json(r))
}
async fn obs_stream(State(app): S) -> Api<Json<Value>> {
    let password = config::key("obs")?.unwrap_or_default();
    let port = app.config().obs_port;
    Ok(Json(
        crate::obs::stream_status(&app, port, &password).await?,
    ))
}
#[derive(Deserialize)]
struct StreamTarget {
    #[serde(flatten)]
    obs: Obs,
    server: String,
    #[serde(default)]
    key: String,
}
async fn obs_stream_set(State(app): S, Json(q): Json<StreamTarget>) -> Api<Json<Value>> {
    let password = q.obs.password()?;
    let r = crate::obs::set_stream(&app, q.obs.port, &password, &q.server, &q.key).await?;
    q.obs.remember(&app).await?;
    Ok(Json(r))
}
#[derive(Deserialize)]
struct GoLive {
    #[serde(flatten)]
    obs: Obs,
    /// Omitted: only read the state, with the port and password in this request.
    #[serde(default)]
    live: Option<bool>,
}
async fn obs_live(State(app): S, Json(q): Json<GoLive>) -> Api<Json<Value>> {
    let password = q.obs.password()?;
    let r = match q.live {
        Some(live) => crate::obs::set_live(&app, q.obs.port, &password, live).await?,
        None => crate::obs::stream_status(&app, q.obs.port, &password).await?,
    };
    q.obs.remember(&app).await?;
    Ok(Json(r))
}
async fn obs_app() -> Json<Value> {
    Json(json!({"installed":crate::obs::installed().await}))
}
async fn obs_open() -> Api<Json<Value>> {
    crate::obs::open().await?;
    Ok(ok())
}
async fn soundcheck(State(app): S, Json(q): Json<Words>) -> Api<Json<Value>> {
    let line = text(&q.text, SPEECH_LIMIT)?;
    crate::soundcheck::send(&app, &line).await?;
    Ok(ok())
}
async fn test_audio(State(app): S, Path(id): Path<String>) -> Response {
    match crate::soundcheck::read(&app, &id) {
        Some(b) => asset("audio/wav", b),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
async fn test_receipt(
    State(app): S,
    Path((id, client)): Path<(String, String)>,
) -> Api<Json<Value>> {
    crate::soundcheck::receipt(&app, &id, &client)?;
    Ok(ok())
}

fn ext_header(h: &axum::http::HeaderMap) -> Option<&str> {
    h.get("x-file-ext")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 16)
}

async fn tracks(State(app): S) -> Api<Json<Value>> {
    Ok(Json(json!(crate::library::list(&app)?)))
}
async fn track_add(
    State(app): S,
    h: axum::http::HeaderMap,
    Path(title): Path<String>,
    b: Bytes,
) -> Api<Json<Value>> {
    Ok(Json(json!(
        crate::library::add(&app, &title, ext_header(&h), &b).await?
    )))
}
async fn track_remove(State(app): S, Path(id): Path<uuid::Uuid>) -> Api<Json<Value>> {
    crate::library::remove(&app, id).await?;
    Ok(ok())
}
async fn tracks_clear(State(app): S) -> Api<Json<Value>> {
    let removed = crate::library::clear(&app).await?;
    Ok(Json(json!({"ok": true, "removed": removed})))
}
async fn track_play(State(app): S, Path(id): Path<uuid::Uuid>) -> Api<Json<Value>> {
    if !crate::library::list(&app)?.iter().any(|t| t.id == id) {
        return Err(anyhow::anyhow!("曲目不存在").into());
    }
    speech::enqueue(&app, Job::Track(id))?;
    Ok(ok())
}
async fn track_audio(State(app): S, Path(id): Path<uuid::Uuid>) -> Api<Response> {
    let (mime, bytes) = crate::library::playback_audio(&app, id).await?;
    Ok(asset(mime, bytes))
}
async fn track_wav(State(app): S, Path(id): Path<uuid::Uuid>) -> Api<Response> {
    let bytes = crate::library::playback_wav(&app, id).await?;
    Ok(asset("audio/wav", bytes))
}

async fn bgm_tracks(State(app): S) -> Api<Json<Value>> {
    Ok(Json(json!(crate::library::bgm_list(&app)?)))
}
async fn bgm_add(
    State(app): S,
    h: axum::http::HeaderMap,
    Path(title): Path<String>,
    b: Bytes,
) -> Api<Json<Value>> {
    let item = crate::library::bgm_add(&app, &title, ext_header(&h), &b).await?;
    Ok(Json(json!(item)))
}
async fn bgm_remove(State(app): S, Path(id): Path<uuid::Uuid>) -> Api<Json<Value>> {
    crate::library::bgm_remove(&app, id).await?;
    Ok(ok())
}
async fn bgm_clear(State(app): S) -> Api<Json<Value>> {
    let removed = crate::library::bgm_clear(&app).await?;
    Ok(Json(json!({"ok": true, "removed": removed})))
}
async fn bgm_audio(State(app): S, Path(id): Path<uuid::Uuid>) -> Api<Response> {
    let (mime, bytes) = crate::library::bgm_audio(&app, id).await?;
    Ok(asset(mime, bytes))
}
async fn bgm_wav(State(app): S, Path(id): Path<uuid::Uuid>) -> Api<Response> {
    let bytes = crate::library::bgm_wav(&app, id).await?;
    Ok(asset("audio/wav", bytes))
}

fn stage_subscription(
    app: &App,
) -> (
    std::collections::VecDeque<Value>,
    tokio::sync::broadcast::Receiver<Value>,
) {
    let media = crate::media::Media::lock(app);
    (media.snapshot(), app.stage_tx.subscribe())
}

async fn stage_events(State(app): S) -> Response {
    let (initial, rx) = stage_subscription(&app);
    let quit = app.quit.clone();
    let stream = futures_util::stream::unfold(
        (initial, rx, app),
        |(mut pending, mut rx, app)| async move {
            let chunk = loop {
                if let Some(mut event) = pending.pop_front() {
                    // A subscriber can pause between snapshot creation and sending this line.
                    if event["event"] == "subtitle_state" {
                        use crate::media::{Media, Part};
                        event = Media::lock(&app).event(Part::Subtitle);
                    }
                    break Bytes::from(format!("data: {event}\n\n"));
                }
                match tokio::time::timeout(std::time::Duration::from_secs(15), rx.recv()).await {
                    Ok(Ok(event)) => pending.push_back(event),
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        (pending, rx) = stage_subscription(&app);
                    }
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => return None,
                    Err(_) => break Bytes::from_static(b": ping\n\n"),
                }
            };
            Some((Ok::<_, std::convert::Infallible>(chunk), (pending, rx, app)))
        },
    )
    .take_until(quit.cancelled_owned());
    let mut r = Response::new(axum::body::Body::from_stream(stream));
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    r.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    r
}

#[derive(Deserialize)]
struct Choreo {
    on: bool,
}
async fn choreo(State(app): S, Json(q): Json<Choreo>) -> Api<Json<Value>> {
    // Acknowledge a toggle after any socket write already admitted has finished.
    let _air = app.on_air.write().await;
    crate::choreo::enable(&app, q.on)?;
    Ok(ok())
}

#[cfg(test)]
mod tests;
