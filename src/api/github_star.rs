use super::{Api, S, ok};
use crate::state::App;
use anyhow::Context;
use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

const DISMISSED: &str = "github-star-prompt-dismissed";
const STAR: &str = "user/starred/JASON-QWeb/Vorela";
const QUERY: &str = r#"query={repository(owner:"JASON-QWeb",name:"Vorela"){viewerHasStarred}}"#;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/github-star", get(invitation).put(star))
        .route("/api/github-star/dismiss", post(dismiss))
}

// Finder-launched apps may not inherit Homebrew's PATH. Use the local user's
// CLI login, including when Vorela was launched from a shell with a CI token.
async fn gh_api(args: &[&str]) -> Option<Vec<u8>> {
    let gh = [
        "/opt/homebrew/bin/gh",
        "/usr/local/bin/gh",
        "/opt/local/bin/gh",
    ]
    .into_iter()
    .find(|path| Path::new(path).is_file())
    .unwrap_or("gh");
    let result = Command::new(gh)
        .args(["api", "--hostname", "github.com"])
        .args(args)
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = timeout(Duration::from_secs(8), result).await.ok()?.ok()?;
    output.status.success().then_some(output.stdout)
}

async fn invitation(State(app): S) -> Json<&'static str> {
    if app.dir.join(DISMISSED).try_exists().unwrap_or(true) {
        return Json("hidden");
    }
    let result = gh_api(&[
        "graphql",
        "-f",
        QUERY,
        "--jq",
        ".data.repository.viewerHasStarred",
    ])
    .await;
    Json(match result.as_deref().map(<[u8]>::trim_ascii) {
        Some(b"true") => "hidden",
        Some(b"false") => "star",
        _ => "link",
    })
}

async fn star() -> Json<bool> {
    Json(
        gh_api(&["--method", "PUT", "--silent", STAR])
            .await
            .is_some(),
    )
}

async fn dismiss(State(app): S) -> Api<Json<Value>> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(app.dir.join(DISMISSED))
        .context("无法保存 Star 提醒偏好")?;
    Ok(ok())
}
