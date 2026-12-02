use crate::{api, state::App};
use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{MethodRouter, get},
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

fn authorize(app: &App, port: u16, req: &Request) -> Result<(), StatusCode> {
    let h = req.headers();
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let allowed = host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}");
    if !allowed {
        return Err(StatusCode::FORBIDDEN);
    }
    if let Some(origin) = h.get(header::ORIGIN)
        && origin.as_bytes() != format!("http://{host}").as_bytes()
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let path = req.uri().path();
    if path.starts_with("/api/") {
        let candidate = h
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        let secret = match path {
            p if p == "/api/output"
                || p.starts_with("/api/frame/")
                || p.starts_with("/api/test-audio/")
                || p.starts_with("/api/stage/") =>
            {
                &app.tokens.stage
            }
            "/api/ingest" => &app.tokens.ingest,
            _ => &app.tokens.admin,
        };
        if !bool::from(candidate.as_bytes().ct_eq(secret.as_bytes())) {
            return Err(StatusCode::UNAUTHORIZED);
        }
    } else if req.method() != Method::GET && req.method() != Method::HEAD {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    Ok(())
}

async fn guard(State((app, port)): State<(App, u16)>, req: Request, next: Next) -> Response {
    let mut r = match authorize(&app, port, &req) {
        Err(status) => status.into_response(),
        Ok(()) => {
            // Drain admitted requests before transferring ownership of the data directory.
            let _request = app.http_gate.read().await;
            tokio::select! {
                biased;
                _ = app.quit.cancelled() => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                response = next.run(req) => response,
            }
        }
    };
    let h = r.headers_mut();
    h.entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    r
}
fn matches_etag(headers: &HeaderMap, tag: &HeaderValue) -> bool {
    let mut fields = headers.get_all(header::IF_NONE_MATCH).iter();
    let Some(first) = fields.next() else {
        return false;
    };
    let mut combined = std::borrow::Cow::Borrowed(first.as_bytes());
    for field in fields {
        let list = combined.to_mut();
        list.push(b',');
        list.extend_from_slice(field.as_bytes());
    }
    let field = combined.trim_ascii();
    if field == b"*" {
        return true;
    }
    let mut quoted = false;
    let mut matched = false;
    for item in field.split(|&byte| {
        if byte == b'"' {
            quoted = !quoted;
        }
        byte == b',' && !quoted
    }) {
        let item = item.trim_ascii();
        if item == b"*" {
            return false;
        }
        matched |= item.strip_prefix(b"W/").unwrap_or(item) == tag.as_bytes();
    }
    matched && !quoted
}

pub(crate) fn revalidate(headers: &HeaderMap, tag: &HeaderValue) -> Option<Response> {
    matches_etag(headers, tag).then(|| with_etag(StatusCode::NOT_MODIFIED.into_response(), tag))
}

pub(crate) fn with_etag(mut response: Response, tag: &HeaderValue) -> Response {
    response.headers_mut().insert(header::ETAG, tag.clone());
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

fn embedded(mime: &'static str, bytes: &'static [u8]) -> MethodRouter<App> {
    let tag = HeaderValue::try_from(format!(r#""{:x}""#, Sha256::digest(bytes))).unwrap();
    get(move |headers: HeaderMap| {
        let tag = tag.clone();
        async move {
            revalidate(&headers, &tag).unwrap_or_else(|| {
                with_etag(
                    ([(header::CONTENT_TYPE, mime)], Body::from(bytes)).into_response(),
                    &tag,
                )
            })
        }
    })
}

fn js(source: &'static str) -> MethodRouter<App> {
    embedded("text/javascript; charset=utf-8", source.as_bytes())
}
fn web_assets() -> Router<App> {
    static INDEX: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        include_str!("../web/index.html").replace(
            "<!-- settings-panel -->",
            include_str!("../web/settings.html").trim_end(),
        )
    });

    Router::new()
        .route("/", get(|| async { Html(INDEX.as_str()) }))
        .route(
            "/stage",
            get(|| async { Html(include_str!("../web/stage.html")) }),
        )
        .route("/online-bgm.js", js(include_str!("../web/online-bgm.js")))
        .route("/studio.js", js(include_str!("../web/studio.js")))
        .route("/github-star.js", js(include_str!("../web/github-star.js")))
        .route(
            "/studio-audience.js",
            js(include_str!("../web/studio-audience.js")),
        )
        .route(
            "/studio-library.js",
            js(include_str!("../web/studio-library.js")),
        )
        .route(
            "/studio-controls.js",
            js(include_str!("../web/studio-controls.js")),
        )
        .route(
            "/studio-session.js",
            js(include_str!("../web/studio-session.js")),
        )
        .route(
            "/studio-monitor.js",
            js(include_str!("../web/studio-monitor.js")),
        )
        .route("/settings.js", js(include_str!("../web/settings.js")))
        .route("/i18n.js", js(include_str!("../web/i18n.js")))
        .route("/stage-dance.js", js(include_str!("../web/stage-dance.js")))
        .route(
            "/stage-events.js",
            js(include_str!("../web/stage-events.js")),
        )
        .route(
            "/studio-dance.js",
            js(include_str!("../web/studio-dance.js")),
        )
        .route("/stage-song.js", js(include_str!("../web/stage-song.js")))
        .route(
            "/stage-captions.js",
            js(include_str!("../web/stage-captions.js")),
        )
        .route("/live-audio.js", js(include_str!("../web/live-audio.js")))
        .route(
            "/studio-captions.js",
            js(include_str!("../web/studio-captions.js")),
        )
        .route("/stage.js", js(include_str!("../web/stage.js")))
        .route("/stage-frame.js", js(include_str!("../web/stage-frame.js")))
        .route(
            "/i18n-en.json",
            embedded(
                "application/json; charset=utf-8",
                include_bytes!("../web/i18n-en.json"),
            ),
        )
        .route(
            "/style.css",
            embedded(
                "text/css; charset=utf-8",
                concat!(
                    include_str!("../web/styles/base.css"),
                    include_str!("../web/styles/studio.css"),
                    include_str!("../web/styles/session.css"),
                    include_str!("../web/styles/settings.css"),
                    include_str!("../web/styles/dialogs-and-layout.css"),
                )
                .as_bytes(),
            ),
        )
        .route(
            "/mark.svg",
            get(|| async { axum::response::Redirect::temporary("/mark.png") }),
        )
        .route(
            "/mark.png",
            embedded("image/png", include_bytes!("../web/mark.png")),
        )
}

pub fn router(app: App, port: u16) -> Router {
    web_assets()
        .route(
            "/health",
            get(|| async { ([("x-vorela-version", env!("CARGO_PKG_VERSION"))], "vorela") }),
        )
        .merge(api::routes())
        .layer(middleware::from_fn_with_state((app.clone(), port), guard))
        .with_state(app)
}

#[cfg(test)]
mod tests;
