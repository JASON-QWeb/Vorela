mod api;
mod audience;
mod audio;
mod bgm;
mod choreo;
mod config;
mod dance;
mod desktop;
mod dialogue;
mod director;
mod douyin;
mod file_cache;
mod library;
mod media;
mod music;
mod obs;
mod output;
mod paths;
mod process_group;
mod prompt_store;
mod prompts;
mod replies;
mod server;
mod services;
mod session;
mod soundcheck;
mod speech;
mod state;
mod vidu;
mod wire;

use anyhow::{Context, Result, bail, ensure};
use state::{App, Inner, lock};
use std::{fs::File, io::ErrorKind, path::Path, time::Duration};
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};

const SESSION_GRACE: Duration = Duration::from_secs(20);
const SERVICE_GRACE: Duration = Duration::from_secs(3);

async fn attach(dir: &Path, port: u16) -> Result<()> {
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()?;
    let health = http
        .get(format!("http://127.0.0.1:{port}/health"))
        .send()
        .await?;
    let same_version = health
        .headers()
        .get("x-vorela-version")
        .is_some_and(|value| value.as_bytes() == env!("CARGO_PKG_VERSION").as_bytes());
    ensure!(
        health.text().await? == "vorela",
        "端口 {port} 已被其他程序占用"
    );
    ensure!(
        same_version,
        "另一版本的 Vorela 正在运行。请在方便结束当前任务时，在原控制台的「设置」点「退出 Vorela」，然后重新打开此应用。"
    );
    let instance =
        File::open(dir.join("studio.lock")).context("该端口上的 Vorela 使用其他数据目录")?;
    match instance.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => (),
        Ok(()) => bail!("该端口上的 Vorela 使用其他数据目录"),
        Err(e) => return Err(e.into()),
    }
    let tokens: config::Tokens = config::read_json(&dir.join("access.json"))?;
    // An attached window closes when its existing service releases the data directory.
    std::thread::spawn(move || {
        if instance.lock().is_ok() {
            desktop::service_ended();
        }
    });
    desktop::show(port, &tokens.admin, None)
}
async fn shutdown(app: App) {
    let mut term =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM");
    tokio::select! {
        _ = app.quit.cancelled() => (),
        _ = tokio::signal::ctrl_c() => (),
        _ = term.recv() => (),
    }
    app.quit.cancel();
    stop_session(&app, SESSION_GRACE).await;
}

async fn stop_session(app: &App, grace: Duration) {
    app.quit.cancel();
    let task = lock(&app.session_task).take();
    let _ = session::stop(app);
    if let Some(mut supervisor) = task
        && timeout(grace, &mut supervisor).await.is_err()
    {
        *lock(&app.journal_writable) = false;
        supervisor.abort();
        let _ = supervisor.await;
        lock(&app.run).take();
    }
    // Fence in-flight recovery requests too, before serve releases studio.lock.
    *lock(&app.journal_writable) = false;
}

async fn lock_directory(dir: &Path) -> Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("studio.lock"))?;
    // A relaunch can bind the port just before the previous server finishes cleaning up.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => return Err(error).context("同一数据目录已有 Vorela 在运行"),
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.iter().any(|s| s == "--version") {
        println!("Vorela {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let headless = args.iter().any(|a| a == "--no-open");
    let result = run(headless).await;
    if !headless && let Err(error) = &result {
        desktop::startup_error(error);
    }
    result
}

async fn run(headless: bool) -> Result<()> {
    let dir = config::data_dir()?;
    let port = std::env::var("VORELA_PORT")
        .ok()
        .map(|s| s.parse::<u16>())
        .transpose()?
        .unwrap_or(config::PORT);
    let listener = match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) if e.kind() == ErrorKind::AddrInUse && !headless => {
            return attach(&dir, port).await;
        }
        Err(e) => return Err(e.into()),
    };
    config::prepare_dir(&dir)?;
    let instance = lock_directory(&dir).await?;
    paths::prepare_bundled_avatars(&dir)?;
    let port = listener.local_addr()?.port();
    let app = Inner::new(dir)?;
    if headless {
        return serve(listener, app, port, instance).await;
    }
    let core = tokio::spawn(serve(listener, app.clone(), port, instance));
    let finished = tokio::spawn(async move {
        let result = core.await.context("控制台服务意外终止").and_then(|r| r);
        desktop::service_ended();
        result
    });
    let window = desktop::show(port, &app.tokens.admin, Some(&app.quit));
    app.quit.cancel();
    finished.await??;
    window
}

async fn serve(listener: TcpListener, app: App, port: u16, _directory_lock: File) -> Result<()> {
    let dances = tokio::spawn(dance::watch(app.clone()));
    let prompts = tokio::spawn(prompt_store::watch(app.clone()));
    let douyin = tokio::spawn(douyin::run(app.clone()));
    println!("Vorela 正在 127.0.0.1:{port} 运行");
    let http = drain_http(
        listener,
        server::router(app.clone(), port),
        &app,
        SERVICE_GRACE,
    );
    let (result, ()) = tokio::join!(http, shutdown(app.clone()));
    let (_, _, _, chat, voice) = tokio::join!(
        finish_task(prompts),
        finish_task(dances),
        finish_task(douyin),
        timeout(SERVICE_GRACE, services::ModelService::Chat.stop(&app)),
        timeout(SERVICE_GRACE, services::ModelService::Voice.stop(&app)),
    );
    for cleanup in [chat, voice] {
        cleanup.context("等待本机模型停止超时")??;
    }
    Ok(result?)
}

async fn drain_http(
    listener: TcpListener,
    routes: axum::Router,
    app: &App,
    grace: Duration,
) -> std::io::Result<()> {
    let server = axum::serve(listener, routes)
        .with_graceful_shutdown(app.quit.clone().cancelled_owned())
        .into_future();
    tokio::pin!(server);
    let result = tokio::select! {
        result = &mut server => result,
        _ = app.quit.cancelled() => timeout(grace, server).await.unwrap_or(Ok(())),
    };
    app.quit.cancel();
    // Axum may have detached connection tasks at the HTTP deadline. Every handler
    // owns a read permit until it returns, including synchronous file commits.
    let _drained = app.http_gate.write().await;
    result
}

async fn finish_task(mut task: JoinHandle<()>) {
    if timeout(SERVICE_GRACE, &mut task).await.is_err() {
        task.abort();
        let _ = timeout(SERVICE_GRACE, task).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    use tokio::process::Command;

    #[tokio::test]
    async fn shutdown_deadline_preserves_unconfirmed_session_for_next_launch() {
        let dir = tempfile::tempdir().unwrap();
        let app = Inner::new(dir.path().into()).unwrap();
        let directory = lock_directory(dir.path()).await.unwrap();
        let (reply, incoming) = tokio::sync::oneshot::channel();
        let recovery = tokio::spawn({
            let old = app.clone();
            async move {
                let confirmation = incoming.await.unwrap();
                session::save_report(&old, "unconfirmed-session", &confirmation)
            }
        });
        let journal = serde_json::json!({"started":42,"id":"unconfirmed-session"});
        config::write_json(&dir.path().join("open-session.json"), &journal).unwrap();
        let (run, _rx) = session::Run::new();
        *lock(&app.run) = Some(run.clone());
        // A stalled close would write the report if its cloud response arrived.
        let (close, closed) = tokio::sync::oneshot::channel::<()>();
        let core = app.clone();
        *lock(&app.session_task) = Some(tokio::spawn(async move {
            if closed.await.is_ok() {
                session::save_report(
                    &core,
                    "unconfirmed-session",
                    &serde_json::from_str(r#"{"live":{"status":"ended"}}"#).unwrap(),
                )
                .unwrap();
            }
        }));
        timeout(
            Duration::from_secs(1),
            stop_session(&app, Duration::from_millis(20)),
        )
        .await
        .unwrap();
        assert!(
            close.send(()).is_err(),
            "shutdown must join the aborted close task"
        );
        let confirmed = serde_json::from_str(r#"{"live":{"status":"ended"}}"#).unwrap();
        drop(directory);
        let _new_directory = lock_directory(dir.path()).await.unwrap();
        assert!(reply.send(confirmed).is_ok());
        assert!(recovery.await.unwrap().is_err());
        assert!(!dir.path().join("sessions.jsonl").exists());
        assert!(run.stop.is_cancelled());
        assert_eq!(
            config::read_json::<serde_json::Value>(&dir.path().join("open-session.json")).unwrap(),
            journal
        );
        assert_eq!(
            Inner::new(dir.path().into()).unwrap().snapshot().phase,
            "unconfirmed"
        );

        assert!(lock(&app.run).is_none());
        timeout(Duration::from_millis(50), stop_session(&app, SESSION_GRACE))
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn http_commits_drain_before_directory_handoff() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = Inner::new(dir.path().into())?;
        let instance = lock_directory(dir.path()).await?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let core = app.clone();
        let mut service = tokio::spawn(async move {
            let _directory = instance;
            drain_http(
                listener,
                server::router(core.clone(), port),
                &core,
                Duration::from_millis(20),
            )
            .await
        });

        // Stop the real audio-live handler inside its synchronous settings transaction.
        let (locked, ready) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let writer = app.clone();
        let blocker = tokio::task::spawn_blocking(move || {
            let _conf = lock(&writer.conf);
            locked.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        ready.await?;
        let request = |volume| {
            app.http
                .post(format!("http://127.0.0.1:{port}/api/audio-live"))
                .bearer_auth(&app.tokens.admin)
                .json(&serde_json::json!({"song_volume":volume}))
                .send()
        };
        let active = tokio::spawn(request(31));
        timeout(Duration::from_secs(2), async {
            while app.gate.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        let queued = tokio::spawn(request(89));
        app.quit.cancel();
        assert!(
            timeout(Duration::from_millis(100), &mut service)
                .await
                .is_err()
        );
        let next = File::open(dir.path().join("studio.lock"))?;
        assert!(matches!(
            next.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        release.send(())?;
        blocker.await?;
        service.await??;
        next.try_lock()?;
        assert_eq!(
            config::read_json::<config::Settings>(&dir.path().join("settings.json"))?.song_volume,
            31
        );
        let mut settings = app.config();
        settings.song_volume = 43;
        config::write_json(&dir.path().join("settings.json"), &settings)?;
        let _ = active.await?;
        assert!(!queued.await?.is_ok_and(|r| r.status().is_success()));
        assert_eq!(
            config::read_json::<config::Settings>(&dir.path().join("settings.json"))?.song_volume,
            43
        );
        Ok(())
    }

    #[test]
    fn confirmed_report_only_retires_its_own_journal() {
        let dir = tempfile::tempdir().unwrap();
        let app = Inner::new(dir.path().into()).unwrap();
        let journal = dir.path().join("open-session.json");
        let new = serde_json::json!({"started":123,"id":"new"});
        let confirmed =
            serde_json::from_str(r#"{"live":{"status":"ended","billed_seconds":11}}"#).unwrap();
        config::write_json(&journal, &new).unwrap();
        assert!(session::save_report(&app, "old", &confirmed).is_err());
        assert_eq!(
            config::read_json::<serde_json::Value>(&journal).unwrap(),
            new
        );
        assert!(!dir.path().join("sessions.jsonl").exists());
        session::save_report(&app, "new", &confirmed).unwrap();
        assert!(!journal.exists());
        let report: serde_json::Value =
            config::read_json(&dir.path().join("sessions.jsonl")).unwrap();
        assert_eq!(report["id"], "new");
        assert_eq!(report["metrics"]["billed_seconds"], 11);
    }

    #[tokio::test]
    async fn server_reaps_model_children_and_douyin_even_during_startup() {
        let dir = tempfile::tempdir().unwrap();
        let app = Inner::new(dir.path().into()).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let helper = dir.path().join("douyin-helper");
        fs::write(
            &helper,
            "#!/bin/sh\n/bin/sh -c 'trap \"\" TERM; exec /bin/sleep 60' &\necho $! > douyin-child.pid\necho $$ > douyin.pid\nwait\n",
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let helper_port = TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        {
            let mut cfg = lock(&app.conf);
            cfg.live_platform = "douyin".into();
            cfg.douyin_room = "123456".into();
            cfg.douyin_program = helper.to_str().unwrap().into();
            cfg.douyin_port = helper_port;
        }
        let mut pids = vec![];
        for (name, process) in [
            ("chat", &app.chat_service.process),
            ("voice", &app.voice_service.process),
        ] {
            let mut cmd = Command::new("/bin/sh");
            cmd.current_dir(dir.path()).args(["-c",
                r#"/bin/sh -c 'trap "" TERM; exec /bin/sleep 60' & echo $! > "$1.child"; echo $$ > "$1.pid"; wait"#,
                "model-launcher", name]);
            *process.lock().await = Some(process_group::ProcessGroup::spawn(&mut cmd).unwrap());
        }
        let service_lock = lock_directory(dir.path()).await.unwrap();
        let service = tokio::spawn(serve(listener, app.clone(), port, service_lock));
        let pid = timeout(Duration::from_secs(5), async {
            loop {
                if let Some(pid) = fs::read_to_string(dir.path().join("douyin.pid"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        pids.push(pid);
        for file in [
            "douyin-child.pid",
            "chat.child",
            "voice.child",
            "chat.pid",
            "voice.pid",
        ] {
            pids.push(
                fs::read_to_string(dir.path().join(file))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap(),
            );
        }
        app.quit.cancel();
        timeout(Duration::from_secs(5), service)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            app.chat_service.process.lock().await.is_none()
                && app.voice_service.process.lock().await.is_none()
        );
        for pid in pids {
            let process = Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "pid="])
                .output()
                .await
                .unwrap();
            assert!(
                process.stdout.is_empty(),
                "process {pid} still present after shutdown"
            );
        }
    }
}
