use super::*;
use crate::state::Inner;
use anyhow::Result;

const EMBEDDED: &[&str] = &[
    "/studio.js",
    "/github-star.js",
    "/studio-audience.js",
    "/studio-library.js",
    "/studio-controls.js",
    "/studio-session.js",
    "/settings.js",
    "/i18n.js",
    "/i18n-en.json",
    "/online-bgm.js",
    "/stage-dance.js",
    "/stage-events.js",
    "/studio-dance.js",
    "/stage-song.js",
    "/stage-captions.js",
    "/live-audio.js",
    "/studio-captions.js",
    "/stage.js",
    "/style.css",
    "/mark.png",
    "/stage-frame.js",
    "/studio-monitor.js",
];

#[test]
fn wildcard_must_be_the_entire_combined_if_none_match_field() {
    let tag = HeaderValue::from_static(r#""target,tag""#);
    let matches = |fields: &[&'static str]| {
        let mut headers = HeaderMap::new();
        for &value in fields {
            headers.append(header::IF_NONE_MATCH, HeaderValue::from_static(value));
        }
        matches_etag(&headers, &tag)
    };
    assert!(matches(&["  *  "]));
    assert!(matches(&[r#""other""#, r#"W/"target,tag""#]));
    assert!(matches(&[r#""other,*", W/"target,tag""#]));
    assert!(!matches(&[r#"W/"irrelevant", *"#]));
    assert!(!matches(&[r#""other""#, "*"]));
    assert!(!matches(&["*", "*"]));
    assert!(!matches(&[r#"W/"target,tag""#, "*"]));
    assert!(!matches(&[r#""*""#]));
}

#[tokio::test]
async fn cold_sdk_revalidation_reports_an_unavailable_upstream() -> Result<()> {
    use std::{sync::Arc, time::Duration};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let dir = tempfile::tempdir()?;
    let mut app = Inner::new(dir.path().into())?;
    let proxy = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let proxy_url = format!("http://{}", proxy.local_addr()?);
    Arc::get_mut(&mut app).unwrap().http = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(proxy_url)?)
        .build()?;
    let upstream = tokio::spawn(async move {
        let (mut socket, _) = proxy.accept().await?;
        let mut line = String::new();
        BufReader::new(&mut socket).read_line(&mut line).await?;
        socket
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            .await?;
        Ok::<_, std::io::Error>(line)
    });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(axum::serve(listener, router(app.clone(), port)).into_future());
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()?
        .get(format!("http://127.0.0.1:{port}/sdk/trtc.js"))
        .timeout(Duration::from_secs(3))
        .header(header::IF_NONE_MATCH, "*")
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert!(!response.headers().contains_key(header::ETAG));
    assert!(
        response.json::<serde_json::Value>().await?["error"]
            .as_str()
            .is_some()
    );
    assert!(
        upstream
            .await??
            .starts_with("CONNECT cdn.jsdelivr.net:443 ")
    );
    assert!(app.sdk_gate.get().is_none());
    server.abort();
    Ok(())
}

#[tokio::test]
async fn static_assets_revalidate_by_content_and_dynamic_routes_stay_private() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(axum::serve(listener, router(app.clone(), port)).into_future());
    let get = |path| app.http.get(format!("http://127.0.0.1:{port}{path}"));
    for &path in EMBEDDED {
        let fresh = get(path)
            .header(header::IF_NONE_MATCH, r#""some,*,other""#)
            .send()
            .await?;
        assert_eq!(fresh.status(), StatusCode::OK, "{path}");
        let tag = fresh.headers()[header::ETAG].to_str()?.to_owned();
        assert_eq!(fresh.headers()[header::CACHE_CONTROL], "no-cache");
        assert_eq!(
            tag,
            format!(r#""{:x}""#, Sha256::digest(fresh.bytes().await?))
        );
        let cached = get(path)
            .header(header::IF_NONE_MATCH, r#""old""#)
            .header(header::IF_NONE_MATCH, format!(r#""other", W/{tag}"#))
            .send()
            .await?;
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED, "{path}");
        assert_eq!(cached.headers()[header::ETAG], tag);
        assert_eq!(cached.headers()[header::CACHE_CONTROL], "no-cache");
        assert_eq!(cached.headers()["x-content-type-options"], "nosniff");
        assert_eq!(cached.headers()["referrer-policy"], "no-referrer");
        assert_eq!(cached.headers()["x-frame-options"], "DENY");
        assert!(cached.bytes().await?.is_empty());
    }
    for path in [
        "/",
        "/stage",
        "/health",
        "/api/status",
        "/api/config",
        "/api/monitor",
        "/dance-video/00000000-0000-0000-0000-000000000000",
    ] {
        let response = get(path)
            .bearer_auth(&app.tokens.admin)
            .header(header::IF_NONE_MATCH, "*")
            .send()
            .await?;
        assert_ne!(response.status(), StatusCode::NOT_MODIFIED, "{path}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!response.headers().contains_key(header::ETAG));
    }
    let denied = get("/api/status")
        .header(header::IF_NONE_MATCH, "*")
        .send()
        .await?;
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(denied.headers()[header::CACHE_CONTROL], "no-store");
    server.abort();
    Ok(())
}
