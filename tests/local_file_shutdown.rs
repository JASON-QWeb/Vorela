use anyhow::{Context, Result};
use std::{fs, net::SocketAddr, os::unix::fs::FileTypeExt, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::timeout,
};

#[tokio::test]
async fn cold_sdk_and_avatar_reject_fifos_and_the_headless_process_exits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let sdk = dir.path().join("trtc-5.21.0.js");
    let avatar = dir.path().join("avatar.image");
    assert!(
        Command::new("mkfifo")
            .arg(&sdk)
            .arg(&avatar)
            .status()
            .await?
            .success()
    );
    let mut server = Command::new(env!("CARGO_BIN_EXE_vorela"))
        .arg("--no-open")
        .env("VORELA_DATA_DIR", dir.path())
        .env("VORELA_PORT", "0")
        .env("VORELA_ENV_FILE", dir.path().join(".env"))
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = BufReader::new(server.stdout.take().unwrap()).lines();
    let line = timeout(Duration::from_secs(5), stdout.next_line())
        .await??
        .context("server exited before announcing its address")?;
    let addr = line
        .split_whitespace()
        .find_map(|s| s.parse::<SocketAddr>().ok())
        .context("server address")?;
    let tokens: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join("access.json"))?)?;
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()?;
    let admin = tokens["admin"].as_str().unwrap();
    let get = |path| {
        http.get(format!("http://{addr}{path}"))
            .bearer_auth(admin)
            .send()
    };
    let (sdk_response, avatar_response) = tokio::join!(get("/sdk/trtc.js"), get("/api/avatar"));
    let quit = http
        .post(format!("http://{addr}/api/quit"))
        .bearer_auth(admin)
        .send()
        .await?;
    assert!(quit.status().is_success());
    // Dropping a runtime also waits for blocking filesystem workers. Check the actual process.
    assert!(
        timeout(Duration::from_secs(4), server.wait())
            .await??
            .success()
    );
    let sdk_response = sdk_response?;
    let avatar_response = avatar_response?;
    for response in [&sdk_response, &avatar_response] {
        assert!(response.status().is_client_error());
        assert_eq!(response.headers()["cache-control"], "no-store");
    }
    assert_eq!(
        sdk_response.json::<serde_json::Value>().await?["error"],
        "expected a regular file"
    );
    assert!(fs::metadata(sdk)?.file_type().is_fifo());
    assert!(fs::metadata(avatar)?.file_type().is_fifo());
    Ok(())
}
