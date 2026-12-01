use super::*;
use crate::{
    process_group::ProcessGroup,
    services::{LocalModel, ModelService},
};
use reqwest::Method;
use std::{
    fs,
    net::TcpListener as StdListener,
    os::fd::{AsFd, OwnedFd},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::Command,
    sync::oneshot,
    time::{sleep, timeout},
};

const ROUTE_TEST: &str =
    "api::tests::model_services::service_routes_check_readiness_and_stop_only_owned_processes";
const EXTERNAL: &str = "该服务不是由当前 Vorela 启动，请手动关闭对应进程";
const WAIT: Duration = Duration::from_secs(3);

#[tokio::test]
async fn voice_launch_validates_download_options_before_starting() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = isolated_app(dir.path())?;
    let api = TestApi::start(&app).await?;
    for body in [
        json!({"source":"unknown"}),
        json!({"max_retries":6}),
        json!({"read_timeout":0}),
    ] {
        let response = api
            .request(Method::POST, "/api/voice")
            .bearer_auth(&app.tokens.admin)
            .json(&body)
            .send()
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(app.voice_service.process.lock().await.is_none());
    }
    Ok(())
}

fn isolated_app(dir: &Path) -> Result<App> {
    let mut app = Inner::new(dir.into())?;
    let inner = Arc::get_mut(&mut app).unwrap();
    inner.http = reqwest::Client::builder().no_proxy().build()?;
    for (service, name) in [
        (&mut inner.voice_service, "voice"),
        (&mut inner.chat_service, "chat"),
    ] {
        service.dir = dir.join(name);
        service.port = StdListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
    }
    Ok(app)
}

fn progress(service: &LocalModel) -> Result<PathBuf> {
    fs::create_dir_all(&service.dir)?;
    let path = service.dir.join("progress.json");
    fs::write(&path, r#"{"stage":"load"}"#)?;
    Ok(path)
}

// The child owns the listening socket from its first instruction. Re-execute just
// the HTTP fixture so Stop can exercise real process ownership without a model.
fn health_process(service: &LocalModel) -> Result<ProcessGroup> {
    spawn_health(service, Command::new(std::env::current_exe()?))
}

fn spawn_health(service: &LocalModel, mut cmd: Command) -> Result<ProcessGroup> {
    let listener = StdListener::bind(("127.0.0.1", service.port))?;
    cmd.args(["--exact", ROUTE_TEST])
        .env("VORELA_TEST_MODEL_LISTENER", "1")
        .stdout(Stdio::null())
        .stdin(OwnedFd::from(listener));
    Ok(ProcessGroup::spawn(&mut cmd)?)
}

async fn serve_test_model() -> Result<()> {
    let listener = StdListener::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    listener.set_nonblocking(true)?;
    let api = Router::new()
        .route(
            "/openapi.json",
            get(|| async {
                Json(json!({"info":{"title":"Vorela Voice"},"paths":{"/v1/audio/speech":{}}}))
            }),
        )
        .route(
            "/v1/models",
            get(|| async {
                if let Some(dir) = std::env::var_os("VORELA_TEST_HEALTH_GATE").map(PathBuf::from) {
                    fs::write(dir.join("probing"), []).unwrap();
                    wait_for_file(&dir.join("respond")).await.unwrap();
                }
                Json(json!({"data":[],"language":"en"}))
            }),
        );
    Ok(axum::serve(TcpListener::from_std(listener)?, api).await?)
}

#[tokio::test]
async fn service_routes_check_readiness_and_stop_only_owned_processes() -> Result<()> {
    if std::env::var_os("VORELA_TEST_MODEL_LISTENER").is_some() {
        return serve_test_model().await;
    }
    let dir = tempfile::tempdir()?;
    let app = isolated_app(dir.path())?;
    let api = TestApi::start(&app).await?;
    for (path, local) in [
        ("/api/voice", &app.voice_service),
        ("/api/model", &app.chat_service),
    ] {
        let req = |method| {
            api.request(method, path)
                .bearer_auth(&app.tokens.admin)
                .send()
        };
        assert_eq!(
            api.request(Method::DELETE, path)
                .bearer_auth(&app.tokens.stage)
                .send()
                .await?
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            req(Method::DELETE).await?.json::<Value>().await?["message"],
            "本机服务未运行"
        );
        let idle = req(Method::GET).await?.json::<Value>().await?;
        assert_eq!(
            idle,
            json!({"message":"未启动","ready":false,"starting":false,"managed":false})
        );

        let mut external = health_process(local)?;
        let state = req(Method::GET).await?.json::<Value>().await?;
        assert_eq!(state["managed"], false);
        assert_eq!(state["ready"], path == "/api/model");
        let denied = req(Method::DELETE).await?;
        assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
        assert_eq!(denied.json::<Value>().await?["error"], EXTERNAL);
        assert!(external.status()?.is_none());
        external.stop().await?;

        *local.process.lock().await =
            Some(ProcessGroup::spawn(Command::new("/bin/sleep").arg("60"))?);
        let marker = progress(local)?;
        let starting = req(Method::GET).await?.json::<Value>().await?;
        assert_eq!(starting["managed"], true);
        assert_eq!(starting["starting"], true);
        assert_eq!(starting["progress"]["stage"], "load");
        assert_eq!(
            req(Method::POST).await?.json::<Value>().await?["message"],
            "本机服务正在启动"
        );
        assert_eq!(
            req(Method::DELETE).await?.json::<Value>().await?["message"],
            "已停止本机服务"
        );
        assert!(local.process.lock().await.is_none() && !marker.exists());

        lock(&app.conf).live_language = "en".into();
        *local.process.lock().await = Some(health_process(local)?);
        let ready = req(Method::GET).await?.json::<Value>().await?;
        assert_eq!(ready["ready"], true);
        assert_eq!(ready["starting"], false);
        assert_eq!(ready["managed"], true);
        assert_eq!(
            req(Method::DELETE).await?.json::<Value>().await?["message"],
            "已停止本机服务"
        );
        assert!(local.process.lock().await.is_none());
    }
    app.quit.cancel();
    assert!(ModelService::Chat.stop_user(&app).await.is_err());
    Ok(())
}

#[tokio::test]
async fn stop_reaps_the_exited_group_and_reports_the_replacement_listener() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = isolated_app(dir.path())?;
    let local = &app.chat_service;
    let api = TestApi::start(&app).await?;
    let bound = StdListener::bind(("127.0.0.1", local.port))?;
    let owner = ProcessGroup::spawn(Command::new("/usr/bin/true").stdin(OwnedFd::from(bound)))?;
    timeout(WAIT, async {
        while owner.finished_status()?.is_none() {
            sleep(Duration::from_millis(5)).await;
        }
        Ok::<_, std::io::Error>(())
    })
    .await??;
    let marker = progress(local)?;
    *local.process.lock().await = Some(owner);
    let mut replacement = health_process(local)?;
    let state = ModelService::Chat.status(&app).await;
    assert_eq!(state["ready"], true);
    assert_eq!(state["managed"], false);
    let response = api
        .request(Method::DELETE, "/api/model")
        .bearer_auth(&app.tokens.admin)
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.json::<Value>().await?["error"], EXTERNAL);
    assert!(local.process.lock().await.is_none() && !marker.exists());
    assert!(replacement.status()?.is_none());
    assert_eq!(ModelService::Chat.status(&app).await["ready"], true);
    replacement.stop().await?;

    // An unrelated TCP listener need not serve valid model health responses.
    let unrelated = StdListener::bind(("127.0.0.1", local.port))?;
    *local.process.lock().await = Some(ProcessGroup::spawn(Command::new("/bin/sleep").arg("60"))?);
    assert_eq!(
        ModelService::Chat
            .stop_user(&app)
            .await
            .unwrap_err()
            .to_string(),
        EXTERNAL
    );
    assert!(local.process.lock().await.is_none());
    drop(unrelated);
    assert_eq!(ModelService::Chat.stop_user(&app).await?, "本机服务未运行");
    Ok(())
}

async fn wait_for_file(path: &Path) -> Result<()> {
    Ok(timeout(WAIT, async {
        while !path.exists() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?)
}

#[tokio::test]
async fn cancelled_stop_finishes_reaping_and_clears_progress_without_a_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = isolated_app(dir.path())?;
    let local = &app.voice_service;
    let marker = progress(local)?;
    let (peer, stdin) = std::os::unix::net::UnixStream::pair()?;
    peer.set_nonblocking(true)?;
    let mut peer = tokio::net::UnixStream::from_std(peer)?;
    let mut cmd = Command::new("/bin/sh");
    cmd.current_dir(dir.path())
        .stdin(OwnedFd::from(stdin))
        .args(["-c", "echo $$ > pid.tmp && mv pid.tmp pid && exec /bin/cat"]);
    *local.process.lock().await = Some(ProcessGroup::spawn(&mut cmd)?);
    drop(cmd);
    wait_for_file(&dir.path().join("pid")).await?;
    let pid = fs::read_to_string(dir.path().join("pid"))?
        .trim()
        .parse::<i32>()?;
    {
        let handler = ModelService::Voice.stop_user(&app);
        tokio::pin!(handler);
        assert!(futures_util::poll!(&mut handler).is_pending());
        // Dropping this unpolled handler after TERM closed the child's socket
        // reproduces a disconnect between process exit and the next reaping poll.
        assert_eq!(timeout(WAIT, peer.read(&mut [0])).await??, 0);
    }
    assert!(timeout(WAIT, local.process.lock()).await?.is_none());
    assert!(!marker.exists());
    assert_eq!(
        unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
    Ok(())
}

async fn delayed_health(
    listener: TcpListener,
    entered: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
) -> Result<()> {
    let (mut client, _) = listener.accept().await?;
    drop(listener); // New connections now see a free port while this response is outstanding.
    let mut buf = [0; 4096];
    assert!(client.read(&mut buf).await? > 0);
    entered.send(()).unwrap();
    resume.await?;
    client
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":[]}",
        )
        .await?;
    Ok(())
}

async fn paused_status(
    app: &App,
    api: &TestApi,
) -> Result<(oneshot::Sender<()>, tokio::task::JoinHandle<Result<Value>>)> {
    let listener = TcpListener::bind(("127.0.0.1", app.chat_service.port)).await?;
    let (entered, probing) = oneshot::channel();
    let (resume, paused) = oneshot::channel();
    let get = api
        .request(Method::GET, "/api/model")
        .bearer_auth(&app.tokens.admin);
    let status = tokio::spawn(async move {
        let (served, response) =
            tokio::join!(delayed_health(listener, entered, paused), get.send(),);
        served?;
        Ok(response?.error_for_status()?.json().await?)
    });
    timeout(WAIT, probing).await??;
    Ok((resume, status))
}

#[tokio::test]
async fn a_managed_health_response_cannot_be_reported_as_external_after_stop() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = isolated_app(dir.path())?;
    let api = TestApi::start(&app).await?;
    // The launcher exits; its descendant actually owns and serves the listening socket.
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", r#"exec 3<&0; "$@" <&3 3<&- &"#, "health-launcher"])
        .arg(std::env::current_exe()?)
        .env("VORELA_TEST_HEALTH_GATE", dir.path());
    *app.chat_service.process.lock().await = Some(spawn_health(&app.chat_service, cmd)?);
    let get = api
        .request(Method::GET, "/api/model")
        .bearer_auth(&app.tokens.admin);
    let status =
        tokio::spawn(async move { get.send().await?.error_for_status()?.json::<Value>().await });
    wait_for_file(&dir.path().join("probing")).await?;
    let stop = ModelService::Chat.stop_user(&app);
    tokio::pin!(stop);
    assert!(futures_util::poll!(&mut stop).is_pending());
    fs::write(dir.path().join("respond"), [])?;
    let (status, stopped) = tokio::join!(status, stop);
    let old = status??;
    assert_eq!(
        (old["ready"].as_bool(), old["managed"].as_bool()),
        (Some(true), Some(true))
    );
    assert_eq!(stopped?, "已停止本机服务");
    let next = ModelService::Chat.status(&app).await;
    assert_eq!(next["ready"], false);
    assert_eq!(next["managed"], false);
    Ok(())
}

#[tokio::test]
async fn an_external_listener_stays_unmanaged_while_a_launcher_is_alive() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = isolated_app(dir.path())?;
    lock(&app.conf).live_language = "en".into();
    for (service, local) in [
        (ModelService::Chat, &app.chat_service),
        (ModelService::Voice, &app.voice_service),
    ] {
        // The launcher already owns another listening fd, but has not bound its service port.
        let elsewhere = StdListener::bind(("127.0.0.1", 0))?;
        let mut launcher = Command::new("/bin/sleep");
        launcher.arg("60").stdin(OwnedFd::from(elsewhere));
        *local.process.lock().await = Some(ProcessGroup::spawn(&mut launcher)?);
        let mut external = health_process(local)?;
        let state = service.status(&app).await;
        assert_eq!(state["ready"], true);
        assert_eq!(state["managed"], false);
        assert_eq!(state["starting"], false);
        if matches!(service, ModelService::Voice) {
            lock(&app.conf).live_language = "zh".into();
            assert!(service.launch(&app, Default::default()).await.is_err());
            assert!(local.process.lock().await.is_some());
        }
        assert_eq!(
            service.stop_user(&app).await.unwrap_err().to_string(),
            EXTERNAL
        );
        assert!(external.status()?.is_none());
        external.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_launcher_binding_mid_probe_does_not_inherit_external_readiness() -> Result<()> {
    const TEST: &str = "api::tests::model_services::the_launcher_binding_mid_probe_does_not_inherit_external_readiness";
    const PORT: &str = "VORELA_TEST_BIND_MODEL_PORT";
    if let Ok(port) = std::env::var(PORT) {
        wait_for_file(Path::new("bind")).await?;
        let listener = TcpListener::bind(("127.0.0.1", port.parse::<u16>()?)).await?;
        fs::write("bound", [])?;
        // A real owned endpoint is now listening, but its models route is still unavailable.
        return Ok(axum::serve(listener, Router::new()).await?);
    }
    let dir = tempfile::tempdir()?;
    let app = isolated_app(dir.path())?;
    let api = TestApi::start(&app).await?;
    let mut launcher = Command::new(std::env::current_exe()?);
    launcher
        .args(["--exact", TEST])
        .env(PORT, app.chat_service.port.to_string())
        .current_dir(dir.path())
        .stdout(Stdio::null());
    *app.chat_service.process.lock().await = Some(ProcessGroup::spawn(&mut launcher)?);
    let (resume, status) = paused_status(&app, &api).await?;
    fs::write(dir.path().join("bind"), [])?;
    wait_for_file(&dir.path().join("bound")).await?;
    resume.send(()).unwrap();
    let state = status.await??;
    assert_eq!(state["ready"], false);
    assert_eq!(state["starting"], true);
    assert_eq!(state["managed"], true);
    ModelService::Chat.stop(&app).await
}

#[tokio::test]
async fn status_does_not_attach_an_old_health_response_to_a_restarted_service() -> Result<()> {
    const TEST: &str = "api::tests::model_services::status_does_not_attach_an_old_health_response_to_a_restarted_service";
    const INIT: &str = "exec /bin/sleep 60\n";
    let dir = tempfile::tempdir()?;
    let Some(init) = std::env::var_os("VORELA_TEST_MODEL_START") else {
        // Only the child test's non-interactive bash reads this file. The real POST
        // spawns a private sleeper before its launcher can install or download anything.
        let init = dir.path().join("bash-init");
        fs::write(&init, INIT)?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", TEST])
            .env("BASH_ENV", &init)
            .env("VORELA_TEST_MODEL_START", init)
            .status()?;
        assert!(status.success());
        return Ok(());
    };
    assert!(
        std::env::var_os("BASH_ENV").as_ref() == Some(&init) && fs::read_to_string(init)? == INIT
    );
    let app = isolated_app(dir.path())?;
    let api = TestApi::start(&app).await?;
    let (resume, old_status) = paused_status(&app, &api).await?;
    let stop = ModelService::Chat.stop_user(&app);
    let start = api
        .request(Method::POST, "/api/model")
        .bearer_auth(&app.tokens.admin)
        .send();
    tokio::pin!(stop, start);
    assert!(futures_util::poll!(&mut stop).is_pending());
    assert!(futures_util::poll!(&mut start).is_pending());
    resume.send(()).unwrap();
    let (status, stopped, started) = tokio::join!(old_status, stop, start);
    let status = status??;
    assert_eq!(
        (status["ready"].as_bool(), status["managed"].as_bool()),
        (Some(true), Some(false))
    );
    assert_eq!(stopped?, "本机服务未运行");
    assert_eq!(
        started?.error_for_status()?.json::<Value>().await?["message"],
        "正在启动本机模型，首次使用会下载依赖与权重"
    );
    let next = ModelService::Chat.status(&app).await;
    assert_eq!(next["ready"], false);
    assert_eq!(next["starting"], true);
    assert_eq!(next["managed"], true);
    assert_eq!(ModelService::Chat.stop_user(&app).await?, "已停止本机服务");
    Ok(())
}
