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

    if cfg.tts_mode != "system" {
        let (scene, label) = if buffered_gifts.is_empty() {
            (Scene::SongEnd, "唱完谢幕")
        } else {
            (Scene::SongGifts, "唱完谢礼")
        };
        let gifts = crate::director::format_gift_summary(cfg, &buffered_gifts);
        if let Some((profile, line)) =
            song_phrase(app, run, cfg, scene, &[("song", title), ("gifts", &gifts)])
        {
            let mut thanks_at = Some(now());
            let mut playback = ReplyPlayback {
                app,
                run,
                cfg,
                epoch: o,
                at: &mut thanks_at,
            };
            playback
                .response(&profile, Decision::Speak(line.clone()), &[])
                .await?;
            app.event(label, line);
        }
    }
    Ok(())
}
