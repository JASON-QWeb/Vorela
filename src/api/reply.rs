use super::{Api, S, SPEECH_LIMIT, asset, text};
use crate::{audience, audio, replies::Chat, speech, state::App};
use anyhow::Result;
use axum::{Json, extract::State, response::Response};
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Draft {
    text: String,
    viewer: Option<String>,
}

pub(super) fn chat(app: &App, line: &str, viewer: Option<&str>) -> Result<Chat> {
    audience::operator_reply(text(line, SPEECH_LIMIT)?, viewer, app.config().is_english())
}

pub(super) async fn preview(State(app): S, Json(draft): Json<Draft>) -> Api<Response> {
    let chat = chat(&app, &draft.text, draft.viewer.as_deref())?;
    let pcm = speech::preview_reply(&app, &chat).await?;
    Ok(asset("audio/wav", audio::wav(&pcm)))
}
