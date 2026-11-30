use super::{Api, S};
use crate::{
    media::{Media, Part},
    output,
    state::lock,
};
use anyhow::Context;
use axum::{Json, extract::State};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BgmControl {
    action: String,
    #[serde(default)]
    id: Option<uuid::Uuid>,
}
pub(super) async fn bgm_control(State(app): S, Json(q): Json<BgmControl>) -> Api<Json<Value>> {
    let mut media = Media::lock(&app);
    let items = crate::library::bgm_list(&app)?;
    {
        let mut s = lock(&app.screen);
        let available = !items.is_empty() || s.requested_bgm.is_some();
        match q.action.as_str() {
            "toggle" | "start" | "stop" => {
                let enable = q.action == "start" || (q.action == "toggle" && !s.bgm_enabled);
                if enable && !available {
                    return Err(anyhow::anyhow!("请先导入背景音乐").into());
                }
                s.bgm_enabled = enable;
                if enable {
                    s.failed_bgm.clear();
                }
                s.bgm_revision = s.bgm_revision.wrapping_add(1);
            }
            "next" => {
                if !available {
                    return Err(anyhow::anyhow!("背景音乐列表为空").into());
                }
                s.advance_bgm(&items);
            }
            "select" => {
                let id = q.id.context("请选择要播放的背景音乐")?;
                s.bgm_index = items
                    .iter()
                    .position(|t| t.id == id)
                    .context("找不到该背景音乐")?;
                s.requested_bgm = None;
                s.failed_bgm.clear();
                s.bgm_enabled = true;
                s.bgm_revision = s.bgm_revision.wrapping_add(1);
            }
            _ => return Err(anyhow::anyhow!("未知背景音乐操作").into()),
        }
    }
    media.changed(&[Part::Bgm]);
    let bgm = output::bgm_snapshot(&app);
    Ok(Json(
        json!({"ok": true, "bgm": bgm, "media_version":media.version(), "boot_id":app.boot_id}),
    ))
}

#[derive(Deserialize)]
pub(super) struct StageClient {
    lease_epoch: Option<u64>,
    revision: Option<u64>,
    failed: Option<uuid::Uuid>,
    track_id: Option<uuid::Uuid>,
    client: String,
}
pub(super) async fn stage_bgm_next(State(app): S, Json(q): Json<StageClient>) -> Api<Json<Value>> {
    let mut media = Media::lock(&app);
    let items = crate::library::bgm_list(&app)?;
    let report_failure = {
        let mut s = lock(&app.screen);
        let track = s
            .requested_bgm
            .as_ref()
            .or_else(|| items.get(s.bgm_index % items.len().max(1)));
        let current = track.map(|t| t.id);
        if s.lease.is_empty()
            || s.seen
                .is_none_or(|seen| seen.elapsed() >= crate::dance::LEASE)
            || s.lease != q.client
            || q.lease_epoch.is_some_and(|epoch| !s.epoch_in_lease(epoch))
            || s.dance.is_some()
            || !s.bgm_enabled
            || current.is_none()
            || q.track_id != current
            || q.failed.is_some_and(|id| Some(id) != current)
            || q.revision != Some(s.bgm_revision)
        {
            return Ok(Json(json!({"ok": false})));
        }
        if let Some(id) = q.failed {
            if items.iter().any(|t| t.id == id) {
                s.failed_bgm.insert(id);
            }
        } else {
            s.failed_bgm.clear();
        }
        s.advance_bgm(&items);
        q.failed.is_some()
    };
    if report_failure {
        app.event("背景音乐", "在线曲目播放失败，已跳过");
    }
    media.changed(&[Part::Bgm]);
    let bgm = output::bgm_snapshot(&app);
    Ok(Json(media.stamped(json!({"ok": true, "bgm": bgm}))))
}
