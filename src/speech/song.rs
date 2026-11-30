use super::*;

struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            h.abort();
        }
    }
}

pub(super) fn clear_stage_song(app: &App) {
    Media::lock(app).clear_song();
}

fn song_phrase(
    app: &App,
    run: &Run,
    cfg: &Settings,
    scene: Scene,
    fields: &[(&str, &str)],
) -> Option<(Arc<Snapshot>, String)> {
    let profile = app
        .prompts
        .active(&cfg.prompt_profile, cfg.is_english())
        .ok()?;
    let line = lock(&run.variants).scene(&profile, scene, fields)?;
    Some((profile, line))
}

pub(super) async fn play_track(
    app: &App,
    run: &Arc<Run>,
    o: u64,
    at: &mut Option<u64>,
    id: uuid::Uuid,
) -> Result<()> {
    let tracks = crate::library::list(app)?;
    let (raw_title, next_idx) = tracks
        .iter()
        .enumerate()
        .find(|(_, t)| t.id == id)
        .map(|(i, t)| (t.title.clone(), (i + 1) % tracks.len().max(1)))
        .unwrap_or_else(|| ("当前曲目".into(), 0));
    if !tracks.is_empty() {
        run.next_track_index.store(next_idx, Ordering::Relaxed);
    }
    let pcm = crate::library::audio(app, id).await?;
    let cfg = app.config();
    let title = crate::config::resolve_song_title(&cfg, &raw_title);
    let use_stage_audio = cfg.song_audio_mode == "stage";

    let playback_id = uuid::Uuid::new_v4().to_string();
    let prepared = begin_song(
        app,
        run,
        o,
        &title,
        use_stage_audio.then_some((id, &playback_id)),
    )?;
    sing_intro(app, run, o, at, &cfg, &title, use_stage_audio).await?;
    app.event("唱歌", format!("开始演唱《{title}》"));

    let sync_offset_ms = if use_stage_audio {
        app.config().song_sync_offset_ms as u64
    } else {
        0
    };
    let sing_act = cfg.active_singing_action().trim();
    let sing_cue = (!sing_act.is_empty()).then(|| DelayedCue {
        delay_ms: singing_cue_delay_ms(&pcm, use_stage_audio, sync_offset_ms),
        label: "唱歌神态",
        action: sing_act,
    });
    let sync_guard = prepared.map(|version| {
        schedule_stage(
            app.clone(),
            run.clone(),
            o,
            playback_id,
            version,
            sync_offset_ms,
        )
    });

    let sent_sing_action =
        stream_pcm_cued(app, run, o, at, pcm, String::new(), PcmKind::Song(sing_cue)).await?;

    // Wait the remaining sync tail so the song finishes cleanly before unmuting TRTC or resetting pose.
    let tail_ms = if use_stage_audio {
        sync_offset_ms
    } else {
        SING_CUE_MIN_DELAY_MS
    };
    if tail_ms > 0 {
        tokio::time::sleep(Duration::from_millis(tail_ms)).await;
    }
    drop(sync_guard);
    clear_stage_song(app);
    finish_song(app, run, o, &cfg, &title, sent_sing_action).await
}

fn current_run(app: &App, run: &Run, epoch: u64) -> bool {
    !run.stop.is_cancelled()
        && *run.epoch.borrow() == epoch
        && lock(&app.run)
            .as_deref()
            .is_some_and(|active| std::ptr::eq(active, run))
}

pub(super) fn begin_song(
    app: &App,
    run: &Run,
    epoch: u64,
    title: &str,
    stage: Option<(uuid::Uuid, &str)>,
) -> Result<Option<u64>> {
    let mut media = Media::lock(app);
    ensure!(current_run(app, run, epoch), "播出内容已取消");
    {
        let _g = lock(&run.song_gifts);
        run.singing.store(true, Ordering::SeqCst);
    }
    {
        let mut v = lock(&app.view);
        v.singing = true;
        v.current_song = title.to_owned();
    }
    let Some((id, playback_id)) = stage else {
        media.changed(&[Part::Bgm]);
        return Ok(None);
    };
    let vol = app.config().song_volume as f32 / 100.0;
    lock(&app.screen).song = Some(crate::state::StageSong {
        prepared_version: media.version() + 1,
        playback_id: playback_id.to_owned(),
        track_id: id.to_string(),
        title: title.to_owned(),
        state: "prepare".into(),
        started_at: None,
        volume: vol,
    });
    media.changed(&[Part::Song, Part::Bgm]);
    Ok(Some(media.version()))
}

async fn sing_intro(
    app: &App,
    run: &Run,
    o: u64,
    at: &mut Option<u64>,
    cfg: &Settings,
    title: &str,
    use_stage_audio: bool,
) -> Result<()> {
    let mut spoke_intro = false;
    if cfg.tts_mode != "system"
        && let Some((_, intro)) = song_phrase(app, run, cfg, Scene::SongIntro, &[("song", title)])
    {
        match audio::synth(&app.http, cfg, &intro).await {
            Ok(intro_pcm) => {
                app.event("开唱报幕", intro.clone());
                stream_pcm(app, run, o, at, intro_pcm, intro).await?;
                spoke_intro = true;
                // Give Vidu a clean beat to finish rendering the spoken intro before starting to sing.
                tokio::time::sleep(Duration::from_millis(INTRO_SETTLE_MS)).await;
            }
            Err(e) => {
                ensure!(o == *run.epoch.borrow(), "播出内容已取消");
                app.event("开唱报幕跳过", format!("语音合成失败，直接开始演唱：{e}"));
            }
        }
    }

    if use_stage_audio && !spoke_intro {
        // Brief window so Stage finishes prebuffering the local Hi-Fi track.
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Ok(())
}

fn schedule_stage(
    app: App,
    run: Arc<Run>,
    epoch: u64,
    playback_id: String,
    version: u64,
    sync_offset_ms: u64,
) -> AbortOnDrop {
    AbortOnDrop(Some(tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(sync_offset_ms)).await;
        start_prepared_song(&app, &run, epoch, &playback_id, version);
    })))
}

pub(super) fn start_prepared_song(
    app: &App,
    run: &Run,
    epoch: u64,
    playback_id: &str,
    version: u64,
) {
    let mut media = Media::lock(app);
    if !current_run(app, run, epoch) {
        return;
    }
    {
        let mut sc = lock(&app.screen);
        let Some(song) = sc.song.as_mut().filter(|s| {
            s.playback_id == playback_id && s.prepared_version == version && s.state == "prepare"
        }) else {
            return;
        };
        song.state = "play".into();
        song.started_at = Some(Instant::now());
    }
    media.changed(&[Part::Song]);
}

async fn finish_song(
    app: &App,
    run: &Run,
    o: u64,
    cfg: &Settings,
    title: &str,
    sent_sing_action: bool,
) -> Result<()> {
    // Song audio finished: atomically leave gift-buffering state and collect buffered gifts.
    let buffered_gifts = {
        let mut g = lock(&run.song_gifts);
        let drained = std::mem::take(&mut *g);
        run.singing.store(false, Ordering::SeqCst);
        drained
    };
    run.last_song_end_ms.store(now(), Ordering::Relaxed);

    let post_act = cfg.active_post_sing_action().trim();
    if !post_act.is_empty() {
        send(run, o, Command::Signal(9, wire::text_msg(post_act))).await?;
    } else if sent_sing_action {
        send(run, o, Command::Signal(15, json!({}))).await?;
    }

    // Keep an explicit pause between finishing the song and starting post-song thanks.
    let gap = cfg.utterance_gap as u64;
    if gap > 0 {
        tokio::time::sleep(Duration::from_secs(gap)).await;
    }

    sing_outro(app, run, o, title, &buffered_gifts).await
}

async fn sing_outro(
    app: &App,
    run: &Run,
    epoch: u64,
    title: &str,
    mut gifts: &[crate::session::PendingGift],
) -> Result<()> {
    use crate::audience::{GiftPolicy, gift_policy, read_gift};

    // The host can switch policy during playback or the quiet interval after it.
    let cfg = app.config();
    if cfg.tts_mode == "system" {
        return Ok(());
    }
    let mut at = Some(now());
    let mut playback = ReplyPlayback {
        app,
        run,
        cfg: &cfg,
        epoch,
        at: &mut at,
    };
    let mut policy = gift_policy(&cfg);
    while policy == GiftPolicy::Read
        && let Some((gift, rest)) = gifts.split_first()
    {
        let line = read_gift(
            cfg.is_english(),
            gift.author.as_deref(),
            &gift.gift_name,
            gift.count,
        );
        match playback.speak(line.clone()).await {
            Ok(_) => app.event("礼物朗读", line),
            Err(e) if current_run(app, run, epoch) => app.event("播出错误", e.to_string()),
            Err(e) => return Err(e),
        }
        gifts = rest;
        if gifts.is_empty() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(cfg.utterance_gap.into())).await;
        policy = gift_policy(&app.config());
        if policy == GiftPolicy::Ignore {
            return Ok(());
        }
    }
    let (scene, label, summary) = if policy == GiftPolicy::Thank && !gifts.is_empty() {
        (
            Scene::SongGifts,
            "唱完谢礼",
            crate::director::format_gift_summary(&cfg, gifts),
        )
    } else {
        (Scene::SongEnd, "唱完谢幕", String::new())
    };
    if let Some((profile, line)) = song_phrase(
        app,
        run,
        &cfg,
        scene,
        &[("song", title), ("gifts", &summary)],
    ) {
        playback
            .response(&profile, Decision::Speak(line.clone()), &[])
            .await?;
        app.event(label, line);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audience, state::Inner};
    use axum::{Json, Router, http::StatusCode, routing::post};
    use serde_json::Value;

    async fn toggle_thanks_during_readout(
        dir: &std::path::Path,
        language: &str,
        gifts: [(&str, &str, u32); 2],
    ) -> Result<Vec<String>> {
        let app = Inner::new(dir.into())?;
        let (run, mut rx) = Run::new();
        *lock(&app.run) = Some(run.clone());
        app.phase("live", "");

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let base = format!("http://{}", listener.local_addr()?);
        let wav = || audio::wav(&[1; audio::FRAME]);
        let routes = crate::api::routes()
            .route("/tts", post(async move || wav()))
            .with_state(app.clone());
        let service = tokio::spawn(axum::serve(listener, routes).into_future());
        app.set_config(Settings {
            tts_endpoint: format!("{base}/tts"),
            live_language: language.into(),
            song_audio_mode: "vidu".into(),
            utterance_gap: 1,
            ..app.config()
        });
        let toggle = |thanks: bool| {
            app.http
                .post(format!("{base}/api/live-controls"))
                .json(&json!({"auto_thank_gifts":thanks, "audience_mode":"read"}))
                .send()
        };
        let track = crate::library::add(&app, "Song", None, &wav()).await?;
        let mut at = Some(now());
        let playback = play_track(&app, &run, 0, &mut at, track.id);
        tokio::pin!(playback);
        let mut current_line = String::new();
        let mut spoken = Vec::new();
        loop {
            tokio::select! {
                biased;
                Some(packet) = rx.wire.recv() => match packet.cmd {
                    Command::Line(line, _) => current_line = line,
                    // Both the track and each TTS response contain exactly one PCM frame.
                    Command::Audio(_) if current_line.is_empty() => {
                        for (author, name, count) in gifts {
                            let gift = json!({"id":author, "kind":"gift", "author":author, "gift_name":name, "gift_count":count});
                            assert!(audience::receive(&app, serde_json::from_value(gift)?, "local")?);
                        }
                        assert_eq!(lock(&run.song_gifts).len(), 2);
                        toggle(false).await?.error_for_status()?;
                    }
                    Command::Audio(_) if !run.singing.load(Ordering::SeqCst) => {
                        spoken.push(current_line.clone());
                        if spoken.len() == 1 {
                            toggle(true).await?.error_for_status()?;
                        }
                    }
                    _ => (),
                },
                result = &mut playback => { result?; break; }
            }
        }
        service.abort();
        assert_eq!(spoken.len(), 2, "{spoken:?}");
        assert!(
            lock(&app.view)
                .events
                .iter()
                .any(|e| e.kind == "唱完谢礼" && e.text == spoken[1])
        );
        Ok(spoken)
    }

    #[tokio::test]
    async fn enabling_thanks_during_gift_readout_settles_only_the_unread_gifts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let spoken = toggle_thanks_during_readout(
            dir.path(),
            "en",
            [("Lee", "Rose", 3), ("Sam", "Star", 2)],
        )
        .await?;
        assert_eq!(spoken[0], audience::read_gift(true, Some("Lee"), "Rose", 3));
        assert!(spoken[1].contains("Sam for 2 Star") && !spoken[1].contains("Lee"));
        Ok(())
    }

    #[tokio::test]
    async fn enabling_thanks_uses_the_migrated_chinese_line_for_the_remaining_gift() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("prompts/xiaorou");
        std::fs::create_dir_all(&folder)?;
        let profile = folder.join("zh.json");
        std::fs::write(
            &profile,
            r#"["",{"source":"inline","text":""},{"song_gifts":["唱完啦，谢谢大家"]}]"#,
        )?;
        let spoken = toggle_thanks_during_readout(
            dir.path(),
            "zh",
            [("小青", "玫瑰", 3), ("小雨", "星星", 2)],
        )
        .await?;
        assert_eq!(
            spoken,
            [
                "谢谢小青送的3个玫瑰",
                "唱完啦，谢谢大家，也谢谢小雨送的2个星星"
            ]
        );
        assert!(std::fs::read_to_string(profile)?.contains("唱完啦，谢谢大家，也谢谢{gifts}"));
        Ok(())
    }

    #[tokio::test]
    async fn song_gifts_follow_policy_at_admission_and_after_the_outro_gap() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = Inner::new(dir.path().into())?;
        let (run, _rx) = Run::new();
        *lock(&app.run) = Some(run.clone());
        app.phase("live", "");
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let (sent, mut spoken) = mpsc::unbounded_channel();
        let endpoint = format!("http://{}/", listener.local_addr()?);
        let tts = post(move |Json(req): Json<Value>| {
            sent.send(req["input"].as_str().unwrap().to_owned())
                .unwrap();
            async { StatusCode::SERVICE_UNAVAILABLE }
        });
        let service =
            tokio::spawn(axum::serve(listener, Router::new().route("/", tts)).into_future());
        let cfg = Settings {
            tts_endpoint: endpoint,
            utterance_gap: 1,
            live_language: "en".into(),
            ..app.config()
        };

        for (before, during, after, at_settlement, expected) in [
            (false, "review", true, "reply", "outro"),
            (false, "reply", true, "read", "outro"),
            (true, "reply", false, "review", "outro"),
            (true, "review", false, "reply", "outro"),
            (false, "read", false, "review", "outro"),
            (true, "review", false, "read", "read"),
            (false, "read", false, "read", "read"),
            (true, "review", true, "review", "thanks"),
        ] {
            app.set_config(cfg.clone());
            begin_song(&app, &run, 0, "Song", None)?;
            app.set_config(Settings {
                auto_thank_gifts: before,
                audience_mode: during.into(),
                ..cfg.clone()
            });
            let gift = json!({"id":uuid::Uuid::new_v4(), "kind":"gift", "author":"Lee", "gift_name":"Rose", "gift_count":3});
            assert!(audience::receive(
                &app,
                serde_json::from_value(gift)?,
                "local"
            )?);
            assert_eq!(
                lock(&run.song_gifts).len(),
                usize::from(before || during == "read")
            );
            assert!(run.offers.pop(&app, true).is_none());

            tokio::time::pause();
            let outro = finish_song(&app, &run, 0, &cfg, "Song", false);
            tokio::pin!(outro);
            assert!(futures_util::poll!(&mut outro).is_pending());
            assert!(!run.singing.load(Ordering::SeqCst));
            app.set_config(Settings {
                auto_thank_gifts: after,
                audience_mode: at_settlement.into(),
                ..cfg.clone()
            });
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::time::resume();
            // Capture the actual synthesis request, independently of local codecs or voices.
            assert_eq!(outro.await.is_ok(), expected == "read");
            let line = spoken.try_recv()?;
            match expected {
                "read" => assert_eq!(line, audience::read_gift(true, Some("Lee"), "Rose", 3)),
                "thanks" => assert!(line.contains("Lee for 3 Rose")),
                _ => assert!(!line.contains("Lee") && !line.contains("Rose")),
            }
            assert!(lock(&run.song_gifts).is_empty());
        }
        service.abort();
        Ok(())
    }
}
