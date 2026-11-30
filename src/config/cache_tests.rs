use super::*;

#[test]
fn fifo_key_files_fail_promptly_for_reads_and_writes_and_can_be_replaced() -> Result<()> {
    use std::{
        os::unix::fs::{FileTypeExt, OpenOptionsExt},
        sync::mpsc,
        time::Duration,
    };
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".env");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()?
            .success()
    );
    let (done, result) = mpsc::channel();
    let fifo = path.clone();
    let worker = std::thread::spawn(move || {
        let read_failed = env_entries(&fifo).is_err();
        let write_failed = write_env_key(&fifo, "vidu", "value").is_err();
        let _ = done.send((read_failed, write_failed));
    });
    let received = result.recv_timeout(Duration::from_secs(1));
    if received.is_err() {
        // Unstick a blocking-open regression so the test can report the timeout.
        let unblock = fs::File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)?;
        fs::remove_file(&path)?;
        drop(unblock);
    }
    worker.join().unwrap();
    assert_eq!(received?, (true, true));
    assert!(fs::metadata(&path)?.file_type().is_fifo());
    fs::remove_file(&path)?;
    write_env_key(&path, "vidu", "restored")?;
    assert_eq!(env_entries(&path)?[key_env_vars("vidu")[0]], "restored");
    Ok(())
}

#[test]
fn keys_and_song_titles_follow_the_selected_files_and_environment() -> Result<()> {
    const CHILD: &str = "VORELA_CONFIG_CACHE_TEST_CHILD";
    if env::var_os(CHILD).is_none() {
        // Exercise the public APIs with isolated process variables, including in parallel test runs.
        let dir = tempfile::tempdir()?;
        let mut child = std::process::Command::new(env::current_exe()?);
        for &var in key_env_vars("vidu")
            .iter()
            .chain(key_env_vars("douyin"))
            .chain(key_env_vars("youtube"))
        {
            child.env_remove(var);
        }
        let status = child
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, dir.path())
            .env("VORELA_ENV_FILE", dir.path().join(".env"))
            .env("VORELA_DATA_DIR", dir.path())
            .env("VORELA_OBS_PASSWORD", "process")
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let path = env_file_path()?;
    let dir = PathBuf::from(env::var_os(CHILD).unwrap());
    assert_eq!(data_dir()?, dir);
    assert_eq!(path, dir.join(".env"));
    assert_eq!(key("vidu")?, None);
    store_key("vidu", "saved")?;
    assert_eq!(key("vidu")?.as_deref(), Some("saved"));
    let first = env_entries(&path)?;
    assert!(Arc::ptr_eq(&first, &env_entries(&path)?));
    store_key("vidu", "updated")?;
    assert_eq!(key("vidu")?.as_deref(), Some("updated"));
    fs::write(&path, "VIDU_API_KEY=external\nVORELA_OBS_PASSWORD=file\n")?;
    assert_eq!(key("vidu")?.as_deref(), Some("external"));
    assert_eq!(key("obs")?.as_deref(), Some("process"));
    store_key("vidu", "")?;
    assert_eq!(key("vidu")?, None);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(check_api_notifications(&dir))?;
    fs::remove_file(&path)?;
    assert_eq!(key("vidu")?, None);
    fs::create_dir(&path)?;
    assert!(key("vidu").is_err());
    assert_eq!(key("obs")?.as_deref(), Some("process"));
    for (folder, name) in [("cn", "CN"), ("en", "EN")] {
        let dir = data_dir()?.join("avatars").join(folder);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("song_titles.txt"), format!("Song = {name}"))?;
    }
    let mut settings = Settings::default();
    assert_eq!(resolve_song_title(&settings, "Song"), "CN");
    settings.live_language = "en".into();
    assert_eq!(resolve_song_title(&settings, "Song"), "EN");
    Ok(())
}

async fn check_api_notifications(dir: &Path) -> Result<()> {
    use serde_json::json;
    use std::time::Duration;
    let app = crate::state::Inner::new(dir.join("studio"))?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let server =
        tokio::spawn(axum::serve(listener, crate::server::router(app.clone(), port)).into_future());
    let mut changes = app.config_changed.subscribe();
    let base = format!("http://127.0.0.1:{port}/api");
    for request in [
        app.http.put(format!("{base}/config")).json(&app.config()),
        app.http
            .put(format!("{base}/key/douyin"))
            .json(&json!({"value":"local-cookie"})),
        app.http
            .post(format!("{base}/audio-live"))
            .json(&json!({"song_volume":67})),
    ] {
        let before = *changes.borrow();
        request
            .bearer_auth(&app.tokens.admin)
            .send()
            .await?
            .error_for_status()?;
        tokio::time::timeout(Duration::from_millis(250), changes.changed()).await??;
        assert!(*changes.borrow() > before);
    }
    assert_eq!(key("douyin")?.as_deref(), Some("local-cookie"));
    let mut cfg = app.config();
    cfg.live_platform = "youtube".into();
    cfg.youtube_video = "dQw4w9WgXcQ".into();
    app.set_config(cfg);
    let mut generation = 0;
    for value in ["test-key", ""] {
        app.http
            .put(format!("{base}/key/youtube"))
            .bearer_auth(&app.tokens.admin)
            .json(&json!({"value":value}))
            .send()
            .await?
            .error_for_status()?;
        let status: serde_json::Value = app
            .http
            .get(format!("{base}/status"))
            .bearer_auth(&app.tokens.admin)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(status["youtube_key_configured"], !value.is_empty());
        let next = status["youtube_generation"].as_u64().unwrap();
        assert!(next > generation);
        generation = next;
    }
    server.abort();
    Ok(())
}
