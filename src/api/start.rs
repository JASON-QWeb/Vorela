use super::{Problem, S, ok};
use crate::session::{self, StartRequest};
use axum::{
    Json,
    body::Bytes,
    extract::{FromRequest, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
pub(super) async fn handle(State(app): S, req: Request) -> Response {
    let request = if req.headers().contains_key(header::CONTENT_TYPE) {
        match Json::<StartRequest>::from_request(req, &app).await {
            Ok(Json(request)) => request,
            Err(error) => return error.into_response(),
        }
    } else {
        // Older clients send an empty POST. A nonempty body must never bypass the terms check.
        match Bytes::from_request(req, &app).await {
            Ok(body) if body.is_empty() => StartRequest::default(),
            Ok(_) => return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response(),
            Err(error) => return error.into_response(),
        }
    };
    session::start(&app, request)
        .await
        .map(|_| ok())
        .map_err(Problem::from)
        .into_response()
}
