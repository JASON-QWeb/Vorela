mod voice_download;
pub use voice_download::VoiceDownload;

use crate::{
    audio::{checked, limited},
    config,
    process_group::{LoopbackListener, ProcessGroup},
    state::App,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use serde_json::{Value, json};
use sha2::{Digest, Sha384};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, ErrorKind},
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpStream, sync::Mutex, time::timeout};

pub const SDK_HASH: &str = "ly1Gkjo/1LyiaAdx8mfZ4N/BpBIgFNVQK4FvKp25yli3N1IZPzfrEXSU/7ijlVfr";
const SDK_URL: &str = "https://cdn.jsdelivr.net/npm/trtc-sdk-v5@5.21.0/trtc.js";
const SDK_LIMIT: usize = 4_000_000;
pub async fn sdk(app: &App) -> Result<Bytes> {
    cached_sdk(app, SDK_URL, SDK_HASH).await
}

async fn cached_sdk(app: &App, url: &str, hash: &'static str) -> Result<Bytes> {
    let bytes = app
        .sdk_gate
        .get_or_try_init(|| async {
            let path = app.dir.join("trtc-5.21.0.js");
            match crate::file_cache::read_regular(path.clone(), SDK_LIMIT).await {
                Ok(bytes) => {
                    if let Ok(verified) = verify_sdk(bytes, hash).await {
                        return Ok(verified);
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::FileTooLarge) => (),
                Err(e) => return Err(e.into()),
            }
            let r = app
                .http
                .get(url)
                .timeout(Duration::from_secs(25))
                .send()
                .await
                .map_err(|e| e.without_url())?;
            let bytes = limited(checked(r, "RTC SDK 下载").await?, SDK_LIMIT).await?;
            let verified = verify_sdk(bytes, hash).await?;
            config::atomic_async(path, verified.clone()).await?;
            Ok::<_, anyhow::Error>(verified)
        })
        .await?;
    Ok(bytes.clone())
}

async fn verify_sdk(bytes: Vec<u8>, hash: &'static str) -> Result<Bytes> {
    tokio::task::spawn_blocking(move || {
        ensure!(
            STANDARD.encode(Sha384::digest(&bytes)) == hash,
            "RTC SDK 完整性校验未通过"
        );
        Ok(Bytes::from(bytes))
    })
    .await?
}

#[derive(Clone, Copy)]
pub enum ModelService {
    Voice,
    Chat,
}

pub struct LocalModel {
    pub port: u16,
    pub dir: PathBuf,
    pub process: Arc<Mutex<Option<ProcessGroup>>>,
}

const EXTERNAL_SERVICE: &str = "该服务不是由当前 Vorela 启动，请手动关闭对应进程";

#[derive(PartialEq, Eq)]
enum Health {
    ConnectionRefused,
    Unready,
    Ready,
}

struct Observation {
    ready: bool,
    language: Option<String>,
    managed: bool,
    exited: Option<ExitStatus>,
}

impl ModelService {
    fn name(self) -> &'static str {
        match self {
            Self::Voice => "voice",
            Self::Chat => "chat",
        }
    }
    pub fn local(self, data_dir: &Path) -> LocalModel {
        let dir = std::env::var_os(format!("VORELA_{}_DIR", self.name().to_uppercase()))
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join(self.name()));
        LocalModel {
            port: match self {
                Self::Voice => 19849,
                Self::Chat => 19847,
            },
            dir,
            process: Default::default(),
        }
    }
    fn instance(self, app: &App) -> &LocalModel {
        match self {
            Self::Voice => &app.voice_service,
            Self::Chat => &app.chat_service,
        }
    }
    fn log(self, app: &App) -> PathBuf {
        app.dir.join(format!("{}.log", self.name()))
    }
    async fn probe(self, app: &App, path: &str) -> Result<Option<Value>, reqwest::Error> {
        let port = self.instance(app).port;
        let r = app
            .model_http
            .get(format!("http://127.0.0.1:{port}{path}"))
            .timeout(Duration::from_secs(2))
            .send()
            .await?;
        if !r.status().is_success() {
            return Ok(None);
        }
        Ok(limited(r, 2_000_000)
            .await
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok()))
    }
    async fn voice_loaded_language(app: &App) -> Option<String> {
        let v = Self::Voice.probe(app, "/v1/models").await.ok()??;
        if let Some(lang) = v["language"].as_str() {
            return Some(lang.to_owned());
        }
        let ids = v["data"]
            .as_array()?
            .iter()
            .filter_map(|item| item["id"].as_str())
            .collect::<Vec<_>>();
        if ids.len() == 1 && ids[0] == config::ZONOS {
            return Some("en".into());
        }
        if ids.len() == 1 && ids[0] == config::MING {
            return Some("zh".into());
        }
        Some("both".into())
    }
    async fn health(self, app: &App) -> Health {
        let path = match self {
            Self::Voice => "/openapi.json",
            Self::Chat => "/v1/models",
        };
        let v = match self.probe(app, path).await {
            Ok(Some(v)) => v,
            Err(error) if error.is_connect() => {
                let refused = anyhow::Error::new(error).chain().any(|cause| {
                    cause
                        .downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() == ErrorKind::ConnectionRefused)
                });
                return if refused {
                    Health::ConnectionRefused
                } else {
                    Health::Unready
                };
            }
            _ => return Health::Unready,
        };
        let ready = match self {
            Self::Voice => {
                v["info"]["title"] == "Vorela Voice" && v["paths"].get("/v1/audio/speech").is_some()
            }
            Self::Chat => v["data"].is_array(),
        };
        if ready {
            Health::Ready
        } else {
            Health::Unready
        }
    }
    async fn stop_process(slot: &mut Option<ProcessGroup>) -> Result<()> {
        if let Some(group) = slot.as_mut() {
            group
                .stop()
                .await
                .map_err(|e| anyhow::anyhow!("无法停止本机模型进程组：{e}"))?;
            *slot = None;
        }
        Ok(())
    }

    pub async fn stop(self, app: &App) -> Result<()> {
        let mut slot = self.instance(app).process.lock().await;
        Self::stop_process(&mut slot).await
    }
    fn clear_progress(dir: &Path) -> Result<()> {
        match fs::remove_file(dir.join("progress.json")) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
    pub async fn stop_user(self, app: &App) -> Result<&'static str> {
        let local = self.instance(app);
        let mut slot = local.process.clone().lock_owned().await;
        let message = if slot.is_some() {
            // Once admitted, finish reaping and deleting this generation's progress even
            // if the HTTP request disappears. Start cannot replace it during cleanup.
            let dir = local.dir.clone();
            slot = tokio::spawn(async move {
                Self::stop_process(&mut slot).await?;
                Self::clear_progress(&dir)?;
                anyhow::Ok(slot)
            })
            .await??;
            "已停止本机服务"
        } else {
            "本机服务未运行"
        };
        let checked = self.ensure_port_free(app).await;
        drop(slot);
        checked?;
        Ok(message)
    }
    async fn ensure_port_free(self, app: &App) -> Result<()> {
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.instance(app).port);
        let connection = tokio::select! {
            biased;
            _ = app.quit.cancelled() => anyhow::bail!("Vorela 正在退出"),
            result = timeout(Duration::from_secs(2), TcpStream::connect(addr)) => result?,
        };
        match connection {
            Ok(_) => anyhow::bail!(EXTERNAL_SERVICE),
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    pub async fn launch(self, app: &App, download: VoiceDownload) -> Result<&'static str> {
        let local = self.instance(app);
        let mut process = local.process.lock().await;
        let observed = tokio::select! {
            biased;
            _ = app.quit.cancelled() => anyhow::bail!("Vorela 正在退出"),
            result = self.observe(app, process.as_ref()) => result?,
        };
        if observed.exited.is_some() {
            Self::stop_process(&mut process).await?;
            Self::clear_progress(&local.dir)?;
        }
        let desired_lang = app.config().live_language;
        if observed.ready {
            if matches!(self, Self::Chat)
                || observed.language.as_deref() == Some(desired_lang.as_str())
            {
                return Ok("本机服务已就绪");
            }
            ensure!(
                observed.managed,
                "本机语音端口 19849 正运行另一语言实例，请先结束旧进程后再启动"
            );
            Self::stop_process(&mut process).await?;
        } else if process.is_some() {
            ensure!(observed.managed, EXTERNAL_SERVICE);
            return Ok("本机服务正在启动");
        }
        self.ensure_port_free(app).await?;
        let dir = &local.dir;
        config::prepare_dir(dir)?;
        config::atomic(
            &dir.join("model_fetch.py"),
            include_bytes!("../runtime/models/model_fetch.py"),
        )?;
        if matches!(self, Self::Voice) {
            config::atomic(
                &dir.join("voice-service.py"),
                include_bytes!("../runtime/models/voice-service.py"),
            )?;
        }
        Self::clear_progress(dir)?;
        let log = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(self.log(app))?;
        let mut cmd = tokio::process::Command::new("/bin/bash");
        cmd.args([
            "-c",
            include_str!("../runtime/models/start-model.sh"),
            "vorela",
            self.name(),
        ])
        .current_dir(dir)
        .env("VORELA_MODEL_DIR", dir)
        .env("VORELA_MODEL_CACHE", app.dir.join("models"))
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true);
        if matches!(self, Self::Voice) {
            download.configure(&mut cmd);
            cmd.env("VORELA_VOICE_LANG", &desired_lang);
        }
        ensure!(!app.quit.is_cancelled(), "Vorela 正在退出");
        let c = ProcessGroup::spawn(&mut cmd).context("无法启动本机模型服务")?;
        *process = Some(c);
        Ok("正在启动本机模型，首次使用会下载依赖与权重")
    }
    async fn observe(self, app: &App, group: Option<&ProcessGroup>) -> io::Result<Observation> {
        let port = self.instance(app).port;
        let mut exited = group
            .map(ProcessGroup::finished_status)
            .transpose()?
            .flatten();
        let mut listener = LoopbackListener::Vacant;
        for _ in 0..3 {
            let health = self.health(app).await;
            let ready = health == Health::Ready;
            let language = if ready && matches!(self, Self::Voice) {
                Self::voice_loaded_language(app).await
            } else {
                None
            };
            let mut managed = false;
            if let Some(group) = group.filter(|_| exited.is_none()) {
                if let Some(status) = group.finished_status()? {
                    exited = Some(status);
                    continue;
                }
                // Downloads and setup usually have no listener. A refused connection
                // identifies that case without running a process inspection each tick.
                let current = if health == Health::ConnectionRefused {
                    LoopbackListener::Vacant
                } else {
                    group.loopback_listener(port).await?
                };
                if current != listener {
                    // Repeat the direct health probe between matching listener snapshots.
                    listener = current;
                    continue;
                }
                managed = health == Health::ConnectionRefused
                    || matches!(listener, LoopbackListener::Owned(_));
            }
            return Ok(Observation {
                ready,
                language,
                managed,
                exited,
            });
        }
        Err(ErrorKind::WouldBlock.into())
    }
    pub async fn status(self, app: &App) -> Value {
        let local = self.instance(app);
        let slot = local.process.lock().await;
        let observed = match self.observe(app, slot.as_ref()).await {
            Ok(observation) => observation,
            Err(error) => {
                return json!({"message":format!("无法查询本机模型进程状态：{error}"), "ready":false, "starting":false, "managed":false});
            }
        };
        let managed = observed.managed;
        if observed.ready {
            if matches!(self, Self::Voice) {
                let desired = app.config().live_language;
                let loaded = observed.language.as_deref();
                let message = match loaded {
                    Some(l) if l == desired && l == "en" => "已就绪（英文 · Willow）",
                    Some(l) if l == desired => "已就绪（中文 · 灵小柔）",
                    Some("en") => "当前为英文语音，与所选中文环境不一致，请重启本机 MLX",
                    Some("zh") => "当前为中文语音，与所选英文环境不一致，请重启本机 MLX",
                    _ => "当前为旧版双语实例，请重启本机 MLX 切换为单语模式",
                };
                return json!({"message":message, "ready":loaded == Some(desired.as_str()), "starting":false, "managed":managed});
            }
            return json!({"message":"已就绪","ready":true,"starting":false,"managed":managed});
        }
        if managed {
            let progress = startup_progress(&local.dir, &self.log(app));
            json!({"message":"启动中","progress":progress,"ready":false,"starting":true,"managed":true})
        } else {
            let message = match observed.exited {
                Some(_)
                    if matches!(self, Self::Voice)
                        && let Some(error) = download_failure(&local.dir) =>
                {
                    error.into()
                }
                Some(status) => format!(
                    "进程已退出（{status}）。详见数据目录中的 {}.log",
                    self.name()
                ),
                None if slot.is_some() => EXTERNAL_SERVICE.into(),
                _ => "未启动".into(),
            };
            json!({"message":message,"ready":false,"starting":false,"managed":false})
        }
    }
}

fn download_failure(dir: &Path) -> Option<&'static str> {
    let p: Value = serde_json::from_slice(&fs::read(dir.join("progress.json")).ok()?).ok()?;
    if p["stage"] != "download_error" {
        return None;
    }
    Some(match p["reason"].as_str()? {
        "space" => "模型下载失败：磁盘空间不足",
        "permission" => "模型下载失败：无法写入模型目录",
        "limited" => "模型下载失败：下载源限流，请稍后再试",
        "network" => "模型下载失败：连接中断或下载源不可用",
        _ => "模型下载失败，详见数据目录中的 voice.log",
    })
}

/// The startup step that start-model.sh and model_fetch.py last recorded in `dir`.
fn startup_progress(dir: &Path, log: &Path) -> Option<Value> {
    let b = fs::read(dir.join("progress.json")).ok()?;
    let p = serde_json::from_slice::<Value>(&b).ok()?;
    let stage = p["stage"].as_str()?;
    if stage == "retry" || (stage == "download" && p["source"].is_string()) {
        return Some(p);
    }
    let (done, total) = match stage {
        "env" | "load" => (0, 0),
        "packages" => fs::read(log)
            .ok()
            .and_then(|log| package_progress(&String::from_utf8_lossy(&log)))
            .unwrap_or((0, 0)),
        "download" => (
            p["done"].as_u64().unwrap_or(0),
            p["total"].as_u64().unwrap_or(0),
        ),
        _ => return None,
    };
    Some(json!({"stage":stage,"done":done,"total":total}))
}

/// Bytes of the larger packages uv has downloaded, out of those it announced.
/// uv only names packages above its size threshold, so smaller ones are not counted.
fn package_progress(log: &str) -> Option<(u64, u64)> {
    let mut sizes = HashMap::new();
    let mut fetched = HashSet::new();
    for line in log.lines().map(str::trim) {
        if let Some((name, size)) = line
            .strip_prefix("Downloading ")
            .and_then(|rest| rest.split_once(" ("))
            && let Some(bytes) = size.strip_suffix(')').and_then(byte_size)
        {
            sizes.insert(name, bytes);
        } else if let Some(name) = line.strip_prefix("Downloaded ") {
            fetched.insert(name);
        }
    }
    let total = sizes.values().sum::<u64>();
    let done = sizes
        .iter()
        .filter(|(name, _)| fetched.contains(*name))
        .map(|(_, bytes)| bytes)
        .sum();
    (total > 0).then_some((done, total))
}

fn byte_size(s: &str) -> Option<u64> {
    let (number, unit) = s.split_at(s.find(|c: char| c.is_ascii_alphabetic())?);
    let scale = match unit {
        "B" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((number.parse::<f64>().ok()? * scale) as u64)
}

#[cfg(test)]
mod tests {
    use super::{package_progress, startup_progress};
    use serde_json::json;

    #[tokio::test]
    async fn sdk_checks_integrity_coalesces_downloads_and_reuses_verified_bytes()
    -> anyhow::Result<()> {
        use super::*;
        use crate::state::Inner;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        // SHA-384 of the standard "abc" digest test vector.
        const HASH: &str = "ywB1P0WjXou1oD1pmsZQBycsMqsO3tFjGotgWkP/W+2AhgcroefMI1i67KE0yCWn";
        let calls = Arc::new(AtomicUsize::new(0));
        let route = axum::routing::get({
            let calls = calls.clone();
            move || {
                let attempt = calls.fetch_add(1, Ordering::Relaxed);
                async move { if attempt < 2 { "corrupt" } else { "abc" } }
            }
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let url = format!("http://{}/sdk", listener.local_addr()?);
        let server = tokio::spawn(
            axum::serve(listener, axum::Router::new().route("/sdk", route)).into_future(),
        );
        let dir = tempfile::tempdir()?;
        let app = Inner::new(dir.path().into())?;
        let path = dir.path().join("trtc-5.21.0.js");
        fs::create_dir(&path)?;
        assert!(cached_sdk(&app, &url, HASH).await.is_err());
        fs::remove_dir(&path)?;
        std::os::unix::fs::symlink("/dev/null", &path)?;
        assert!(cached_sdk(&app, &url, HASH).await.is_err());
        fs::remove_file(&path)?;
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        fs::write(&path, "damaged local copy")?;
        assert!(cached_sdk(&app, &url, HASH).await.is_err());
        assert!(app.sdk_gate.get().is_none());
        assert_eq!(fs::read(&path)?, b"damaged local copy");
        fs::File::create(&path)?.set_len(SDK_LIMIT as u64 + 1)?;
        assert!(cached_sdk(&app, &url, HASH).await.is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(fs::metadata(&path)?.len(), 4_000_001);
        assert!(app.sdk_gate.get().is_none());
        let (a, b) = tokio::try_join!(cached_sdk(&app, &url, HASH), cached_sdk(&app, &url, HASH))?;
        assert_eq!(a.as_ptr(), b.as_ptr());
        assert_eq!(fs::read(&path)?, b"abc");
        // Another App initializes from its own local file with the network unavailable.
        server.abort();
        let other_dir = tempfile::tempdir()?;
        let other = Inner::new(other_dir.path().into())?;
        fs::copy(&path, other.dir.join("trtc-5.21.0.js"))?;
        assert_eq!(cached_sdk(&other, &url, HASH).await?.as_ref(), b"abc");
        fs::remove_file(&path)?;
        assert_eq!(cached_sdk(&app, &url, HASH).await?.as_ptr(), a.as_ptr());
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        check_warm_sdk_revalidation(&app).await?;
        Ok(())
    }

    async fn check_warm_sdk_revalidation(app: &crate::state::App) -> anyhow::Result<()> {
        use axum::http::{StatusCode, header};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(
            axum::serve(listener, crate::server::router(app.clone(), port)).into_future(),
        );
        let tag = format!(r#""sha384-{}""#, super::SDK_HASH);
        for matcher in ["*", &tag] {
            let response = app
                .http
                .get(format!("http://127.0.0.1:{port}/sdk/trtc.js"))
                .header(header::IF_NONE_MATCH, matcher)
                .send()
                .await?;
            assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
            assert_eq!(response.headers()[header::ETAG], tag);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
            assert!(response.bytes().await?.is_empty());
        }
        server.abort();
        Ok(())
    }

    #[test]
    fn reads_startup_step_from_progress_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("chat.log");
        let write = |s: &str| std::fs::write(dir.path().join("progress.json"), s).unwrap();
        assert!(startup_progress(dir.path(), &log).is_none());

        write(r#"{"stage":"download","model":"m","done":5,"total":20}"#);
        assert_eq!(
            startup_progress(dir.path(), &log),
            Some(json!({"stage":"download","done":5,"total":20}))
        );
        write("{\"stage\":\"packages\"}\n");
        std::fs::write(&log, "Downloading mlx (2.0MiB)\n Downloaded mlx\n").unwrap();
        assert_eq!(
            startup_progress(dir.path(), &log),
            Some(json!({"stage":"packages","done":2_097_152,"total":2_097_152}))
        );
        write(r#"{"stage":"load","done":9}"#);
        assert_eq!(
            startup_progress(dir.path(), &log),
            Some(json!({"stage":"load","done":0,"total":0}))
        );
        write(r#"{"stage":"other"}"#);
        assert!(startup_progress(dir.path(), &log).is_none());
        write(r#"{"stage":"dow"#);
        assert!(startup_progress(dir.path(), &log).is_none());
    }

    #[test]
    fn counts_uv_downloads_that_finished() {
        let log = "Using Python 3.12.13 environment at: venv\n\
            Resolved 65 packages in 17.67s\n\
            Downloading cpython-3.12.13-macos-aarch64-none (download) (16.0MiB)\n   \
            Building jieba==0.42.1\n\
            Downloading mlx-metal (42.9MiB)\n\
            Downloading pygments (1.2MiB)\n\
            Downloading uvloop (512.0KiB)\n \
            Downloaded pygments\n \
            Downloaded uvloop\n";
        let mib = 1024 * 1024;
        let (done, total) = package_progress(log).unwrap();
        // The interpreter line from `uv venv` is not a package and does not parse.
        assert_eq!(total, 42_900 * mib / 1000 + 1_200 * mib / 1000 + mib / 2);
        assert_eq!(done, 1_200 * mib / 1000 + mib / 2);
        assert!(package_progress("Resolved 3 packages in 1s\n").is_none());
    }
}
