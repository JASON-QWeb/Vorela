use super::*;
use crate::state::Inner;

fn pcm_frames(frames: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(frames.len() * audio::FRAME);
    for &amp in frames {
        let bytes = amp.to_le_bytes();
        for _ in 0..(audio::FRAME / 2) {
            out.extend_from_slice(&bytes);
        }
    }
    out
}

fn test_run() -> (App, Arc<Run>, wire::queue::Receiver) {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().to_path_buf()).unwrap();
    let (run, rx) = Run::new();
    (app, run, rx.wire)
}

#[test]
fn leading_silence_skips_quiet_intro_and_transient_clicks() {
    assert_eq!(leading_silence_ms(&[]), 0);

    let immediate = pcm_frames(&[1200, 1200, 1200, 1200]);
    assert_eq!(leading_silence_ms(&immediate), 0);

    // 5 silent frames, 1 transient click, 4 silent frames, then continuous audio at frame 10 (200 ms)
    let mut amps = vec![0; 5];
    amps.push(2000);
    amps.extend(vec![10; 4]);
    amps.extend(vec![1000; 5]);
    assert_eq!(leading_silence_ms(&pcm_frames(&amps)), 200);

    // All silent falls back to 0 so the cue still fires at base delay
    assert_eq!(leading_silence_ms(&pcm_frames(&[0; 20])), 0);
}

#[test]
fn singing_cue_delay_waits_for_stage_offset_and_leading_silence() {
    let mut amps = vec![0; 15]; // 300 ms silence
    amps.extend(vec![1500; 5]);
    let pcm = pcm_frames(&amps);

    assert_eq!(singing_cue_delay_ms(&pcm, true, 1200), 1500);
    assert_eq!(singing_cue_delay_ms(&pcm, true, 400), 1100);
    assert_eq!(singing_cue_delay_ms(&pcm, false, 1200), 1100);
}

#[tokio::test]
async fn stream_pcm_cued_emits_signal_9_only_after_delay_frames() {
    let (app, run, wrx) = test_run();
    let pcm = Bytes::from(pcm_frames(&[1000; 5])); // 100 ms total
    let mut at = Some(now());

    let sent = stream_pcm_cued(
        &app,
        &run,
        0,
        &mut at,
        pcm,
        String::new(),
        PcmKind::Song(Some(DelayedCue {
            delay_ms: 40,
            label: "唱歌神态",
            action: "自然投入地唱歌",
        })),
    )
    .await
    .unwrap();
    assert!(sent);

    let mut audio_before_signal = 0usize;
    let mut audio_after_signal = 0usize;
    let mut signal_texts = Vec::new();
    while let Ok(pkt) = wrx.try_recv() {
        match pkt.cmd {
            Command::Line(_, _) | Command::GiftAudio { .. } => {}
            Command::Audio(_) => {
                if signal_texts.is_empty() {
                    audio_before_signal += 1;
                } else {
                    audio_after_signal += 1;
                }
            }
            Command::Signal(9, payload) => {
                signal_texts.push(payload["text_msg"]["content"].as_str().unwrap().to_owned());
            }
            Command::Signal(other, _) => panic!("unexpected signal type {other}"),
            Command::ChoreoAction(_, _) => panic!("unexpected choreography during singing"),
        }
    }

    // Frame indices 0 (0ms), 1 (20ms), 2 (40ms -> cue fires after frame 2 audio)
    assert_eq!(audio_before_signal, 3);
    assert_eq!(audio_after_signal, 2);
    assert_eq!(signal_texts, vec!["自然投入地唱歌"]);
}

#[tokio::test]
async fn stream_pcm_cued_skips_signal_if_track_ends_before_delay() {
    let (app, run, wrx) = test_run();
    let pcm = Bytes::from(pcm_frames(&[1000; 2])); // 40 ms total (frames at 0ms, 20ms)
    let mut at = Some(now());

    let sent = stream_pcm_cued(
        &app,
        &run,
        0,
        &mut at,
        pcm,
        String::new(),
        PcmKind::Song(Some(DelayedCue {
            delay_ms: 100,
            label: "唱歌神态",
            action: "自然投入地唱歌",
        })),
    )
    .await
    .unwrap();
    assert!(!sent);

    while let Ok(pkt) = wrx.try_recv() {
        assert!(!matches!(pkt.cmd, Command::Signal(9, _)));
    }
}

#[tokio::test]
async fn scheduled_play_keeps_live_volume_and_cannot_revive_an_older_prepare() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let track = uuid::Uuid::new_v4();
    let (run, _rx) = Run::new();
    *lock(&app.run) = Some(run.clone());
    let old = song::begin_song(&app, &run, 0, "Song", Some((track, "first")))?.unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}/api/audio-live", listener.local_addr()?);
    let service = tokio::spawn(
        axum::serve(listener, crate::api::routes().with_state(app.clone())).into_future(),
    );
    app.http
        .post(url)
        .json(&serde_json::json!({"song_volume":31}))
        .send()
        .await?
        .error_for_status()?;
    let mut events = app.stage_tx.subscribe();
    song::start_prepared_song(&app, &run, 0, "first", old);
    let play = events.try_recv()?;
    assert_eq!(play["event"], "song_play");
    assert!((play["volume"].as_f64().unwrap() - 0.31).abs() < 0.0001);
    assert!(play["media_version"].as_u64().unwrap() > old);
    clear_stage_song(&app);
    let stopped = events.try_recv()?;
    assert_eq!(stopped["event"], "song_stop");
    song::start_prepared_song(&app, &run, 0, "first", old);
    assert!(events.try_recv().is_err());
    let new = song::begin_song(&app, &run, 0, "Song", Some((track, "first")))?.unwrap();
    assert!(new > old);
    events.try_recv()?;
    events.try_recv()?;
    song::start_prepared_song(&app, &run, 0, "wrong-id", new);
    song::start_prepared_song(&app, &run, 0, "first", old);
    assert!(events.try_recv().is_err());
    song::start_prepared_song(&app, &run, 0, "first", new);
    assert_eq!(events.try_recv()?["event"], "song_play");
    service.abort();
    Ok(())
}

#[tokio::test]
async fn delayed_song_start_cannot_survive_interrupt_stop_or_session_replacement() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let track = uuid::Uuid::new_v4();
    let (run, _rx) = Run::new();
    *lock(&app.run) = Some(run.clone());
    let version = song::begin_song(&app, &run, 0, "Song", Some((track, "one")))?.unwrap();
    let mut events = app.stage_tx.subscribe();
    app.phase("live", "");
    interrupt(&app)?;
    assert!(!run.singing.load(Ordering::SeqCst));
    assert!(lock(&app.screen).song.is_none());
    assert_eq!(events.try_recv()?["event"], "song_stop");
    song::start_prepared_song(&app, &run, 0, "one", version);
    assert!(song::begin_song(&app, &run, 0, "Song", Some((track, "late"))).is_err());
    let next = song::begin_song(&app, &run, 1, "Song", Some((track, "two")))?.unwrap();
    let mut events = app.stage_tx.subscribe();
    song::start_prepared_song(&app, &run, 0, "two", next);
    let (replacement, _rx) = Run::new();
    *lock(&app.run) = Some(replacement);
    song::start_prepared_song(&app, &run, 1, "two", next);
    *lock(&app.run) = Some(run.clone());
    run.stop.cancel();
    song::start_prepared_song(&app, &run, 1, "two", next);
    assert!(events.try_recv().is_err());
    assert_eq!(lock(&app.screen).song.as_ref().unwrap().state, "prepare");
    Ok(())
}

#[test]
fn decoded_audio_commits_only_to_its_original_run_and_epoch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = Inner::new(dir.path().into())?;
    let (run, _rx) = Run::new();
    *lock(&app.run) = Some(run.clone());
    app.phase("live", "");
    let before_decode = *run.epoch.borrow();
    let decoded = Bytes::from_static(b"pcm");
    enqueue_decoded(&app, &run, before_decode, decoded.clone())?;
    interrupt(&app)?;
    assert_eq!(lock(&app.view).pending, 0);
    // The same Run is still live when the old decoder returns.
    assert!(Arc::ptr_eq(&run, &app.active()?));
    assert!(enqueue_decoded(&app, &run, before_decode, decoded.clone()).is_err());
    assert!(run.offers.pop(&app, false).is_none());
    let current = *run.epoch.borrow();
    enqueue_decoded(&app, &run, current, decoded.clone())?;
    let queued = run.offers.pop(&app, false).unwrap();
    assert_eq!(queued.epoch, current);
    assert!(matches!(queued.job, Job::Media(bytes, _) if bytes == decoded));
    let (next, _rx) = Run::new();
    *lock(&app.run) = Some(next);
    assert!(enqueue_decoded(&app, &run, current, decoded).is_err());
    assert_eq!(lock(&app.view).pending, 0);
    Ok(())
}
