use crate::{
    audio::{checked, limited},
    config::{Settings, key, now},
    director,
    replies::{Chat, Event},
    session::PendingGift,
    speech::{self, Job},
    state::{App, lock},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::{sync::atomic::Ordering, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Incoming {
    pub id: String,
    pub author: String,
    #[serde(default)]
    pub viewer_id: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub gift: bool,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub gift_name: Option<String>,
    #[serde(default)]
    pub gift_count: Option<u32>,
}

impl Incoming {
    fn gift_name(&self) -> Option<&str> {
        self.gift_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventKind {
    Chat,
    Gift,
    Join,
}

pub fn has_english(name: &str) -> bool {
    name.chars().any(|c| c.is_ascii_alphabetic())
}

pub fn sanitize_author(author: &str, is_english_live: bool) -> Option<String> {
    let trimmed = author.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !is_english_live && has_english(trimmed) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn platform_label(platform: Option<&str>, source: &str) -> Result<&'static str> {
    let raw = platform
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(source);
    match raw.to_ascii_lowercase().as_str() {
        "douyin" => Ok("抖音"),
        "tiktok" => Ok("TikTok"),
        "youtube" => Ok("YouTube"),
        "local" | "simulate" => Ok("本机"),
        _ => bail!("平台仅支持 douyin、tiktok、youtube 或 local"),
    }
}

fn resolve_kind(input: &Incoming) -> Result<EventKind> {
    match input
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("join") => Ok(EventKind::Join),
        Some("gift") => Ok(EventKind::Gift),
        Some("chat") => Ok(if input.gift {
            EventKind::Gift
        } else {
            EventKind::Chat
        }),
        None => Ok(if input.gift {
            EventKind::Gift
        } else {
            EventKind::Chat
        }),
        Some(_) => bail!("事件类型仅支持 chat、gift、join"),
    }
}

fn format_gift_desc(gift_name: &str, count: u32, is_english: bool) -> String {
    if count > 1 {
        if is_english {
            format!("{gift_name} x{count}")
        } else {
            format!("{gift_name}×{count}")
        }
    } else {
        gift_name.to_owned()
    }
}

fn format_spoken_gift_desc(gift_name: &str, count: u64, is_english: bool) -> String {
    if count > 1 {
        if is_english {
            format!("{count} {gift_name}")
        } else {
            format!("{count}个{gift_name}")
        }
    } else {
        gift_name.to_owned()
    }
}

pub fn read_gift(english: bool, viewer: Option<&str>, gift: &str, count: u64) -> String {
    let spoken_gift_desc = format_spoken_gift_desc(gift, count, english);
    match viewer {
        Some(name) if english => format!("Thank you {name} for {spoken_gift_desc}!"),
        Some(name) => format!("谢谢{name}送的{spoken_gift_desc}"),
        None if english => format!("Thank you for {spoken_gift_desc}!"),
        None => format!("谢谢老板送的{spoken_gift_desc}"),
    }
}

pub fn receive(app: &App, input: Incoming, source: &str) -> Result<bool> {
    ensure!(
        input.viewer_id.as_ref().is_none_or(|id| id.len() <= 250),
        "观众标识不能超过 250 字节"
    );
    let author = input.author.trim();
    let text = input.text.trim();
    ensure!(
        !input.id.is_empty()
            && input.id.len() <= 250
            && !author.is_empty()
            && author.chars().count() <= 80,
        "消息 ID 或作者无效"
    );
    let kind = resolve_kind(&input)?;
    let plat = platform_label(input.platform.as_deref(), source)?;

    match kind {
        EventKind::Chat => {
            ensure!(
                !text.is_empty() && text.chars().count() <= 600,
                "弹幕长度须在 1 至 600 字内"
            );
        }
        EventKind::Gift => {
            let name = input.gift_name().unwrap_or(text);
            ensure!(
                !name.is_empty() && name.chars().count() <= 200 && text.chars().count() <= 600,
                "礼物名称或留言无效"
            );
        }
        EventKind::Join => {
            ensure!(text.chars().count() <= 200, "进房附加信息过长");
        }
    }

    {
        let id = format!("{source}/{}", input.id);
        let mut seen = lock(&app.seen);
        if seen.contains(&id) {
            return Ok(false);
        }
        if seen.len() == 2048 {
            seen.pop_front();
        }
        seen.push_back(id);
    }

    let cfg = app.config();
    let live = {
        let mut v = lock(&app.view);
        v.metrics.inputs += 1;
        v.phase == "live"
    };

    match kind {
        EventKind::Join => receive_join(app, &cfg, plat, author, live),
        EventKind::Gift => receive_gift(app, &cfg, plat, &input),
        EventKind::Chat => receive_chat(app, &cfg, plat, &input, source, live)?,
    }
    Ok(true)
}

fn receive_join(app: &App, cfg: &Settings, plat: &str, author: &str, live: bool) {
    if !cfg.is_english() && has_english(author) {
        app.event(
            format!("{plat}·进房"),
            format!("{author}（中文环境已跳过英文用户名）"),
        );
        return;
    }
    app.event(format!("{plat}·进房"), author.to_owned());
    let _admission = crate::media::Media::lock(app);
    if live
        && !app.is_dancing()
        && cfg.welcome_joins
        && cfg.tts_mode != "system"
        && let Ok(run) = app.active()
    {
        let pending = lock(&app.view).pending;
        let current = now();
        let last_join = run.last_join_welcome_ms.load(Ordering::Relaxed);
        let last_act = run.last_activity_ms.load(Ordering::Relaxed);
        let join_cd = cfg.join_welcome_gap as u64 * 1000;
        let act_gap = cfg.utterance_gap as u64 * 1000;
        if !run.singing.load(Ordering::Relaxed)
            && !run.busy.load(Ordering::Relaxed)
            && pending == 0
            && lock(&run.dance_gifts).pending() == 0
            && current.saturating_sub(last_join) >= join_cd
            && current.saturating_sub(last_act) >= act_gap
            && run
                .last_join_welcome_ms
                .compare_exchange(last_join, current, Ordering::SeqCst, Ordering::Relaxed)
                .is_ok()
            && let Err(e) = speech::enqueue_in(
                app,
                &run,
                Job::AutoReply {
                    event: Event::Join(author.to_owned()),
                    label: format!("进房欢迎 · {author}"),
                },
                false,
            )
        {
            app.event("进房", format!("未排入欢迎：{e}"));
        }
    }
}

fn receive_gift(app: &App, cfg: &Settings, plat: &str, input: &Incoming) {
    let author = input.author.trim();
    let text = input.text.trim();
    let gift_count = input.gift_count.unwrap_or(1).max(1);
    let gname = input.gift_name().unwrap_or(text);
    let gift_desc = format_gift_desc(gname, gift_count, cfg.is_english());
    let spoken_gift_desc = format_spoken_gift_desc(gname, u64::from(gift_count), cfg.is_english());
    let detail = if !text.is_empty() && text != gname {
        format!("{author} · {gift_desc} · {text}")
    } else {
        format!("{author} · {gift_desc}")
    };
    app.event(format!("{plat}·礼物"), detail);
    let _admission = crate::media::Media::lock(app);
    let phase = lock(&app.view).phase.clone();
    if matches!(phase.as_str(), "live" | "reconnecting") || app.is_dancing() {
        let safe_author = sanitize_author(author, cfg.is_english());
        let active = lock(&app.run).clone();
        if let Some(run) = active
            && !run.stop.is_cancelled()
        {
            let gift = PendingGift {
                author: safe_author.clone(),
                gift_name: gname.to_owned(),
                count: u64::from(gift_count),
            };
            if phase == "live" && director::try_buffer_song_gift(&run, &gift) {
                app.event(
                    "礼物暂存",
                    format!("正在唱歌，{gift_desc} 已暂存至唱完后统一答谢"),
                );
                return;
            }
            if crate::dance::buffer_gift(app, &run, plat, input, gift) {
                app.event(
                    "礼物暂存",
                    if app.is_dancing() {
                        format!("正在播放舞蹈，{gift_desc} 已暂存至舞蹈结束后统一答谢")
                    } else {
                        format!("正在恢复连线，{gift_desc} 已暂存待谢")
                    },
                );
                return;
            }
            let job = if cfg.auto_thank_gifts {
                if cfg.tts_mode != "system" {
                    Some(Job::AutoReply {
                        event: Event::Gift {
                            viewer: safe_author,
                            name: gname.to_owned(),
                            description: spoken_gift_desc,
                            count: gift_count,
                            comment: (!text.is_empty() && text != gname && text != gift_desc)
                                .then(|| text.to_owned()),
                        },
                        label: format!("感谢礼物 · {gift_desc}"),
                    })
                } else {
                    None
                }
            } else if cfg.audience_mode == "read" {
                let line = read_gift(
                    cfg.is_english(),
                    safe_author.as_deref(),
                    gname,
                    u64::from(gift_count),
                );
                Some(Job::Speak(line))
            } else {
                None
            };
            if let Some(j) = job
                && let Err(e) = speech::enqueue_in(app, &run, j, true)
            {
                app.event("礼物", format!("未排入感谢：{e}"));
            }
        }
    }
}

fn receive_chat(
    app: &App,
    cfg: &Settings,
    plat: &str,
    input: &Incoming,
    source: &str,
    live: bool,
) -> Result<()> {
    let author = input.author.trim();
    let text = input.text.trim();
    app.event(format!("{plat}·弹幕"), format!("{author} · {text}"));
    if live {
        let requested = if cfg.song_requests {
            text.strip_prefix("点歌")
                .or_else(|| text.strip_prefix("!song "))
                .or_else(|| text.strip_prefix("song "))
                .map(|s| {
                    s.trim()
                        .trim_start_matches('：')
                        .trim_start_matches(':')
                        .trim()
                })
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let job = if let Some(title) = requested {
            let titles = crate::config::SongTitles::load(cfg);
            let local = crate::library::list(app)?
                .iter()
                .find(|t| t.title == title || titles.resolve(&t.title).eq_ignore_ascii_case(title))
                .map(|t| Job::Track(t.id));
            if local.is_none()
                && let Err(e) = crate::bgm::audience_request(app, title)
            {
                app.event("背景音乐点歌", e.to_string());
            }
            local
        } else {
            let safe_author = sanitize_author(author, cfg.is_english());
            match cfg.audience_mode.as_str() {
                "read" => Some(Job::Speak(text.into())),
                "reply" => Some(Job::Reply(Chat {
                    text: text.into(),
                    viewer: safe_author,
                    viewer_id: input
                        .viewer_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|id| !id.is_empty() && id.len() <= 250)
                        .map(|id| format!("{source}/{plat}/{id}")),
                })),
                _ => None,
            }
        };
        if let Some(j) = job
            && let Ok(run) = app.active()
            && let Err(e) = speech::enqueue_in(app, &run, j, false)
        {
            app.event("弹幕", format!("未排入播出：{e}"));
        }
    }
    Ok(())
}
async fn fetch(app: &App, path: &str, params: &[(&str, &str)], key: &str) -> Result<Value> {
    let r = app
        .http
        .get(format!("https://www.googleapis.com/youtube/v3/{path}"))
        .query(params)
        .header("X-Goog-Api-Key", key)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.without_url())?;
    let b = limited(checked(r, "YouTube").await?, 2_000_000).await?;
    Ok(serde_json::from_slice(&b)?)
}
fn youtube_message(item: &Value) -> Option<Incoming> {
    let text = item.pointer("/snippet/displayMessage")?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let kind_raw = item.pointer("/snippet/type").and_then(Value::as_str);
    let gift = matches!(
        kind_raw,
        Some("superChatEvent" | "superStickerEvent" | "membershipGiftingEvent")
    );
    let gift_name = if gift {
        item.pointer("/snippet/superStickerDetails/superStickerMetadata/altText")
            .and_then(Value::as_str)
            .or_else(|| {
                item.pointer("/snippet/superChatDetails/amountDisplayString")
                    .and_then(Value::as_str)
            })
            .map(|s| s.to_owned())
            .or_else(|| Some("Super Chat".into()))
    } else {
        None
    };
    Some(Incoming {
        gift,
        kind: Some(if gift { "gift" } else { "chat" }.into()),
        platform: Some("youtube".into()),
        gift_name,
        gift_count: gift.then_some(1),
        id: item["id"].as_str()?.into(),
        author: item.pointer("/authorDetails/displayName")?.as_str()?.into(),
        viewer_id: item
            .pointer("/authorDetails/channelId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        text: text.into(),
    })
}
async fn listen(input: &YoutubeInput<'_>, video: &str, credential: &str) -> Result<()> {
    let app = input.app;
    let info = fetch(
        app,
        "videos",
        &[("part", "liveStreamingDetails"), ("id", video)],
        credential,
    )
    .await?;
    let chat = info
        .pointer("/items/0/liveStreamingDetails/activeLiveChatId")
        .and_then(Value::as_str)
        .context("该视频未开放实时聊天或尚未开播")?;
    let mut cursor = String::new();
    let mut fails = 0;
    loop {
        let mut query = vec![
            ("liveChatId", chat),
            ("part", "snippet,authorDetails"),
            ("maxResults", "200"),
        ];
        if !cursor.is_empty() {
            query.push(("pageToken", &cursor));
        }
        let page = match fetch(app, "liveChat/messages", &query, credential).await {
            Ok(v) => {
                if cursor.is_empty() || fails > 0 {
                    input.status("YouTube 已连接");
                }
                fails = 0;
                v
            }
            Err(e) if fails < 3 => {
                fails += 1;
                input.status("YouTube 弹幕重连中");
                app.event("弹幕", format!("{e}，稍后重试"));
                tokio::time::sleep(Duration::from_secs(5 * fails)).await;
                continue;
            }
            Err(e) => return Err(e),
        };
        if !cursor.is_empty() {
            // The first response contains backlog from before connection.
            for item in page["items"].as_array().into_iter().flatten() {
                if let Some(message) = youtube_message(item) {
                    let _ = receive(app, message, "youtube");
                }
            }
        }
        if page.get("offlineAt").is_some() {
            break;
        }
        cursor = page["nextPageToken"]
            .as_str()
            .context("YouTube 未返回下一页游标")?
            .into();
        let wait = page["pollingIntervalMillis"]
            .as_u64()
            .unwrap_or(5000)
            .max(1000);
        tokio::time::sleep(Duration::from_millis(wait)).await;
    }
    Ok(())
}

struct YoutubeInput<'a> {
    app: &'a App,
    generation: u64,
}

impl YoutubeInput<'_> {
    fn status(&self, text: &str) {
        let mut view = lock(&self.app.view);
        if view.youtube_generation == self.generation {
            text.clone_into(&mut view.input);
        }
    }
}

impl Drop for YoutubeInput<'_> {
    fn drop(&mut self) {
        // JoinSet teardown can abort the collector while its HTTP request is pending.
        self.status("");
    }
}

async fn track_youtube(
    input: &YoutubeInput<'_>,
    stop: CancellationToken,
    listen: impl Future<Output = Result<()>>,
) {
    input.status("YouTube 弹幕连接中");
    tokio::select! {
        biased;
        _ = stop.cancelled() => (),
        result = listen => {
            let msg = match result {
                Ok(()) => "YouTube 聊天已结束".into(),
                Err(e) => e.to_string(),
            };
            input.status(&msg);
            input.app.event("弹幕", msg);
            stop.cancelled().await;
        }
    }
}

pub async fn youtube(app: App, stop: CancellationToken) {
    let (c, _, generation) = app.config_with_collector_generations();
    if c.live_platform != "youtube" || c.youtube_video.is_empty() {
        return;
    }
    let input = YoutubeInput {
        app: &app,
        generation,
    };
    track_youtube(&input, stop, async {
        let k = key("youtube")?.context("请配置 YouTube Data API 密钥")?;
        listen(&input, &c.youtube_video, &k).await
    })
    .await;
}

#[cfg(test)]
mod tests {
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

        let gift_tt = Incoming {
            id: "g1".into(),
            author: "Alice".into(),
            viewer_id: None,
            text: String::new(),
            gift: false,
            kind: Some("gift".into()),
            platform: Some("tiktok".into()),
            gift_name: Some("Rose".into()),
            gift_count: Some(5),
        };
        assert!(receive(&app, gift_tt, "local").unwrap());
        let events = lock(&app.view).events.clone();
        assert_eq!(events.back().unwrap().kind, "TikTok·礼物");
        assert!(events.back().unwrap().text.contains("Rose×5"));

        // Legacy payload without kind/platform still works
        let legacy: Incoming =
            serde_json::from_str(r#"{"id":"l1","author":"小明","text":"晚上好","gift":false}"#)
                .unwrap();
        assert!(receive(&app, legacy, "local").unwrap());
        // Duplicate id is ignored
        let dup: Incoming =
            serde_json::from_str(r#"{"id":"l1","author":"小明","text":"晚上好","gift":false}"#)
                .unwrap();
        assert!(!receive(&app, dup, "local").unwrap());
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
}
