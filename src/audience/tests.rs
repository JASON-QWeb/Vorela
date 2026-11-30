use super::*;
use crate::state::Inner;

#[test]
fn late_youtube_readiness_and_cleanup_cannot_overwrite_the_current_video() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let mut cfg = app.config();
    cfg.live_platform = "youtube".into();
    cfg.youtube_video = "dQw4w9WgXcQ".into();
    app.set_config(cfg.clone());
    let collector = || YoutubeInput {
        app: &app,
        generation: app.snapshot().youtube_generation,
    };
    let old = collector();
    cfg.youtube_video = "abcdefghijk".into();
    app.set_config(cfg);
    old.status("YouTube 已连接");
    assert!(app.snapshot().input.is_empty());
    let current = collector();
    current.status("YouTube 弹幕连接中");
    drop(old);
    assert_eq!(app.snapshot().input, "YouTube 弹幕连接中");
    Ok(())
}

#[tokio::test]
async fn youtube_readiness_clears_on_stop_and_task_abort() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    for abort in [false, true] {
        let stop = CancellationToken::new();
        let (entered, connected) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn({
            let app = app.clone();
            let token = stop.clone();
            async move {
                let input = YoutubeInput {
                    app: &app,
                    generation: app.snapshot().youtube_generation,
                };
                track_youtube(&input, token, async {
                    input.status("YouTube 已连接");
                    entered.send(()).unwrap();
                    std::future::pending().await
                })
                .await;
            }
        });
        connected.await?;
        assert_eq!(app.snapshot().input, "YouTube 已连接");
        if abort {
            worker.abort();
            assert!(worker.await.unwrap_err().is_cancelled());
        } else {
            stop.cancel();
            worker.await?;
        }
        assert!(app.snapshot().input.is_empty());
    }
    Ok(())
}

#[test]
fn skips_english_usernames_only_in_chinese_mode() {
    assert!(has_english("Mike"));
    assert!(has_english("小柔fans"));
    assert!(!has_english("小明123"));
    assert_eq!(sanitize_author("小柔fans", false), None);
    assert_eq!(sanitize_author("小明", false).as_deref(), Some("小明"));
    assert_eq!(sanitize_author("Mike", true).as_deref(), Some("Mike"));
}

#[test]
fn accepts_unified_douyin_tiktok_and_legacy_events() {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().to_path_buf()).unwrap();

    let join_en = Incoming {
        id: "j1".into(),
        author: "Mike_99".into(),
        viewer_id: None,
        text: String::new(),
        gift: false,
        kind: Some("join".into()),
        platform: Some("douyin".into()),
        gift_name: None,
        gift_count: None,
    };
    assert!(receive(&app, join_en, "local").unwrap());
    let events = lock(&app.view).events.clone();
    assert!(events.back().unwrap().text.contains("已跳过英文用户名"));
    assert_eq!(
        serde_json::json!(events.back()).as_object().unwrap().len(),
        3
    );

    let gift_tt = Incoming {
        id: "g1".into(),
        author: "Alice".into(),
        viewer_id: None,
        text: "Encore · please".into(),
        gift: false,
        kind: Some("gift".into()),
        platform: Some("tiktok".into()),
        gift_name: Some("Rose · Gold".into()),
        gift_count: Some(5),
    };
    assert!(receive(&app, gift_tt, "local").unwrap());
    let events = lock(&app.view).events.clone();
    let gift = serde_json::json!(events.back());
    assert_eq!(gift["kind"], "TikTok·礼物");
    assert_eq!(gift["text"], "Alice · Rose · Gold×5 · Encore · please");
    assert_eq!(gift["author"], "Alice");
    assert_eq!(gift["raw_text"], "Rose · Gold×5 · Encore · please");
    assert_eq!(gift["gift_name"], "Rose · Gold");
    assert_eq!(gift["gift_count"], 5);

    // Legacy payload without kind/platform still works
    let legacy: Incoming =
        serde_json::from_str(r#"{"id":"l1","author":"小明","text":"晚上好","gift":false}"#)
            .unwrap();
    assert!(receive(&app, legacy, "local").unwrap());
    let chat = serde_json::json!(app.snapshot().events.back());
    assert_eq!(chat["text"], "小明 · 晚上好");
    assert_eq!(chat["author"], "小明");
    assert_eq!(chat["raw_text"], "晚上好");
    assert_ne!(chat["seq"], gift["seq"]);
    assert!(chat.get("gift_name").is_none() && chat.get("gift_count").is_none());
    // Duplicate id is ignored
    let dup: Incoming =
        serde_json::from_str(r#"{"id":"l1","author":"小明","text":"晚上好","gift":false}"#)
            .unwrap();
    assert!(!receive(&app, dup, "local").unwrap());

    let legacy_gift = serde_json::from_value(serde_json::json!({
        "id":"l2", "author":"小明", "text":"花 · 束", "gift":true
    }))
    .unwrap();
    assert!(receive(&app, legacy_gift, "local").unwrap());
    let gift = serde_json::json!(app.snapshot().events.back());
    assert_eq!(gift["text"], "小明 · 花 · 束");
    assert_eq!(gift["raw_text"], "花 · 束");
    assert_eq!(gift["gift_name"], "花 · 束");
    assert_eq!(gift["gift_count"], 1);
}

fn send_song_gifts(app: &App) {
    for (id, author, name, count) in [
        ("g-1", "小明", "玫瑰", 2),
        ("g-2", "小明", "玫瑰", 3),
        ("g-3", "Bob88", "火箭", 1),
    ] {
        receive(
            app,
            Incoming {
                id: id.into(),
                author: author.into(),
                viewer_id: None,
                text: String::new(),
                gift: true,
                kind: Some("gift".into()),
                platform: Some("douyin".into()),
                gift_name: Some(name.into()),
                gift_count: Some(count),
            },
            "local",
        )
        .unwrap();
    }
}

fn join(app: &App, id: &str, author: &str) {
    receive(
        app,
        Incoming {
            id: id.into(),
            author: author.into(),
            viewer_id: None,
            text: String::new(),
            gift: false,
            kind: Some("join".into()),
            platform: Some("douyin".into()),
            gift_name: None,
            gift_count: None,
        },
        "local",
    )
    .unwrap();
}

#[test]
fn buffers_gifts_while_singing_and_does_not_interrupt_with_joins() {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().to_path_buf()).unwrap();
    let (run, _rx) = crate::session::Run::new();
    run.singing.store(true, Ordering::SeqCst);
    run.busy.store(true, Ordering::SeqCst);
    *lock(&app.run) = Some(run.clone());
    app.phase("live", "ready");

    // While singing: join does not enqueue, gifts go to song_gifts buffer
    join(&app, "j-sing", "小美");
    assert!(run.offers.pop(&app, false).is_none());

    send_song_gifts(&app);
    // Not sent to live gift speech queue yet!
    assert!(run.offers.pop(&app, true).is_none());
    let buffered = lock(&run.song_gifts).clone();
    assert_eq!(buffered.len(), 2);
    assert_eq!(buffered[0].author.as_deref(), Some("小明"));
    assert_eq!(buffered[0].count, 5);
    assert_eq!(buffered[1].author, None); // Bob88 redacted in zh mode
    assert_eq!(buffered[1].gift_name, "火箭");

    // When idle (not singing, not busy): Chinese join enqueues welcome, English join skipped
    run.singing.store(false, Ordering::SeqCst);
    run.busy.store(false, Ordering::SeqCst);
    join(&app, "j-en-idle", "Kevin");
    assert!(run.offers.pop(&app, false).is_none());

    join(&app, "j-zh-idle", "阿花");
    assert!(run.offers.pop(&app, false).is_some());

    // Second join immediately after is skipped by cooldown
    join(&app, "j-zh-cd", "阿强");
    assert!(run.offers.pop(&app, false).is_none());
}
