use super::*;

#[tokio::test(start_paused = true)]
async fn dance_transitions_hide_captions_and_restore_only_an_unexpired_line() -> Result<()> {
    let (_dir, app, clip) = studio();
    let (_run, _rx) = live(&app);
    lock(&app.conf).subtitles = true;
    {
        let mut v = lock(&app.view);
        v.live_id = "session".into();
        v.set_subtitle("Live line".into(), 2000);
    }
    let mut events = app.stage_tx.subscribe();
    let mut caption = || {
        std::iter::from_fn(|| events.try_recv().ok())
            .find(|e| e["event"] == "subtitle_state")
            .unwrap()
    };
    let deadline = lock(&app.view).subtitle_until;
    let first = start_clip(&app, clip).await;
    assert_eq!(caption()["subtitle"], "");
    finish(&app, first, "ended").await;
    let current = caption();
    assert_eq!(current["subtitle"], "Live line");
    assert_eq!(current["subtitle_until"], deadline);
    let second = start_clip(&app, clip).await;
    assert_eq!(caption()["subtitle_until"], 0);
    tokio::time::advance(Duration::from_secs(2)).await;
    finish(&app, second, "ended").await;
    let expired = caption();
    assert_eq!(expired["subtitle"], "");
    assert_eq!(expired["subtitle_until"], 0);
    Ok(())
}

#[test]
fn only_explicit_claims_of_the_observed_lease_can_acquire_a_stage() {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().into()).unwrap();
    let send = |client, epoch: Option<u64>, claim, force, status| {
        output::heartbeat(
            &app,
            serde_json::from_value(json!({
                "client":client,"status":status,"lease_epoch":epoch,"claim":claim,"force":force,
            }))
            .unwrap(),
        )
        .unwrap()
    };
    let first = send(CLIENT, Some(0), true, false, "standby");
    assert_eq!(
        (first["owner"].as_bool(), first["lease_epoch"].as_u64()),
        (Some(true), Some(1))
    );
    let renew = send(CLIENT, Some(1), false, false, "standby");
    assert_eq!(renew["lease_epoch"], 1);
    assert_eq!(
        send(CLIENT, Some(1), false, false, "released")["lease_epoch"],
        2
    );
    // A late renew, a duplicate initial claim and an unversioned old client all arrive after release.
    for (epoch, claim, force) in [
        (Some(1), false, false),
        (Some(0), true, false),
        (None, false, false),
        (Some(1), false, true),
        (Some(2), false, false),
    ] {
        let stale = send(CLIENT, epoch, claim, force, "playing");
        assert_eq!(stale["owner"], false);
        assert_eq!(stale["available"], true);
        assert_eq!(stale["lease_epoch"], 2);
    }
    let next = "second-stage-client";
    assert_eq!(
        send(next, Some(2), true, false, "standby")["lease_epoch"],
        3
    );
    assert_eq!(
        send(CLIENT, Some(1), false, false, "released")["owner"],
        false
    );
    assert_eq!(
        send(CLIENT, Some(3), true, false, "standby")["owner"],
        false
    );
    assert_eq!(
        send(CLIENT, Some(3), false, true, "standby")["lease_epoch"],
        4
    );
    assert_eq!(send(next, Some(3), false, false, "playing")["owner"], false);
    assert_eq!(lock(&app.screen).lease, CLIENT);
    lock(&app.screen).seen = Some(Instant::now() - LEASE);
    let expired = send(CLIENT, Some(4), false, false, "playing");
    assert_eq!(expired["owner"], false);
    assert_eq!(expired["lease_epoch"], 5);
}

#[tokio::test]
async fn dance_progress_and_deadlines_ignore_wall_clock_timestamps() {
    let (_dir, app, clip) = studio();
    let id = start_clip(&app, clip).await;
    receipt(&app, id, CLIENT, "playing").await;
    let start = lock(&app.screen)
        .dance
        .as_ref()
        .unwrap()
        .started_at
        .unwrap();
    for display_time in [0, u64::MAX] {
        let now = start + Duration::from_secs(5);
        {
            let mut s = lock(&app.screen);
            let d = s.dance.as_mut().unwrap();
            d.started = Some(display_time);
            assert_eq!(d.snapshot(now)["elapsed_ms"], 5000);
            s.seen = Some(now);
        }
        expire(&app, &mut Media::lock(&app), now);
        assert!(app.is_dancing());
    }
    let deadline = start + Duration::from_secs(12) + END_GRACE;
    lock(&app.screen).seen = Some(deadline);
    expire(&app, &mut Media::lock(&app), deadline);
    assert!(!app.is_dancing());
    assert_eq!(lock(&app.screen).lease, CLIENT);
}

#[tokio::test]
async fn interrupt_reclaims_full_queues_while_dancing_and_keeps_new_epoch_audio() {
    let (_dir, app, clip) = studio();
    let (run, mut rx) = live(&app);
    lock(&app.conf).utterance_gap = 0;
    let id = start_clip(&app, clip).await;
    let worker = tokio::spawn(speech::worker(app.clone(), run.clone()));
    let enqueue = |sample, priority| {
        let audio = vec![sample; crate::audio::FRAME].into();
        speech::enqueue_in(&app, &run, Job::Media(audio, sample.to_string()), priority)
    };
    let limits = [
        (false, speech::queue::JOB_CAPACITY),
        (true, speech::queue::GIFT_CAPACITY),
    ];
    for (priority, limit) in limits {
        for _ in 0..limit {
            enqueue(1, priority).unwrap();
        }
        assert!(enqueue(1, priority).is_err());
    }
    assert_eq!(
        lock(&app.view).pending as usize,
        limits.iter().map(|p| p.1).sum::<usize>()
    );
    speech::interrupt(&app).unwrap();
    assert_eq!(lock(&app.view).pending, 0);
    enqueue(2, false).unwrap();
    enqueue(3, true).unwrap();
    assert!(
        timeout(Duration::from_millis(30), rx.wire.recv())
            .await
            .is_err()
    );
    assert_eq!(lock(&app.view).pending, 2);
    finish(&app, id, "ended").await;
    let mut heard = Vec::new();
    timeout(Duration::from_secs(1), async {
        while heard.len() < 2 {
            let packet = rx.wire.recv().await.unwrap();
            assert_eq!(packet.epoch, 1);
            if let crate::wire::Command::Audio(bytes) = packet.cmd {
                heard.push(bytes[0]);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(heard, [3, 2]);
    assert_eq!(lock(&app.view).pending, 0);
    run.stop.cancel();
    worker.await.unwrap();
}

#[test]
fn revoke_and_grant_commute_and_cannot_release_another_claim() {
    let dir = tempfile::tempdir().unwrap();
    let app = Inner::new(dir.path().into()).unwrap();
    let report = |client: &str, epoch, id: Uuid, status: &str| {
        output::heartbeat(&app, serde_json::from_value(json!({
            "client":client, "lease_epoch":epoch, "claim_id":id, "status":status, "claim":status != "released"
        })).unwrap()).unwrap()
    };
    let early = Uuid::new_v4();
    report(CLIENT, 0, early, "released");
    assert_eq!(report(CLIENT, 0, early, "standby")["owner"], false);
    let late = Uuid::new_v4();
    let granted = report(CLIENT, 0, late, "standby");
    assert_eq!(granted["claim_id"], late.to_string());
    assert_eq!(granted["lease_epoch"], 1);
    // A stranger and a prior request for the same client cannot revoke this grant.
    report("second-stage-client", 1, late, "released");
    report(CLIENT, 1, early, "released");
    assert_eq!(lock(&app.screen).claim_id, Some(late));
    let released = report(CLIENT, 0, late, "released");
    assert_eq!(released["lease_epoch"], 2);
    assert_eq!(released["available"], true);
    assert!(lock(&app.screen).lease.is_empty());
    assert_eq!(report(CLIENT, 2, late, "standby")["owner"], false);
    let next = Uuid::new_v4();
    assert_eq!(report(CLIENT, 2, next, "standby")["owner"], true);
    report(CLIENT, 0, late, "released");
    assert_eq!(lock(&app.screen).claim_id, Some(next));
}

#[derive(Clone, Copy)]
enum LeaseRequest {
    Claim,
    Force,
    Renew,
    Release,
}

fn lease_report(
    app: &App,
    client: &str,
    epoch: u64,
    id: Option<Uuid>,
    request: LeaseRequest,
) -> Value {
    let body = json!({
        "client":client, "lease_epoch":epoch, "claim_id":id,
        "status":if matches!(request, LeaseRequest::Release) { "released" } else { "standby" },
        "claim":matches!(request, LeaseRequest::Claim), "force":matches!(request, LeaseRequest::Force)
    });
    output::heartbeat(app, serde_json::from_value(body).unwrap()).unwrap()
}

const OTHER: &str = "second-stage-client";

fn overflow_revocations(app: &App, epoch: u64, first: Uuid) {
    let revoke = |id| lease_report(app, OTHER, epoch, Some(id), LeaseRequest::Release);
    assert_eq!(revoke(first)["lease_epoch"], epoch);
    for _ in 1..32 {
        assert_eq!(revoke(Uuid::new_v4())["lease_epoch"], epoch);
    }
    assert_eq!(
        revoke(first)["lease_epoch"],
        epoch,
        "duplicate revocations use no capacity"
    );
    assert_eq!(revoke(Uuid::new_v4())["lease_epoch"], epoch + 1);
}

#[test]
fn revoked_and_pending_claims_cannot_acquire_or_force_after_rollover() {
    use LeaseRequest::*;
    for occupied in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let app = Inner::new(dir.path().into()).unwrap();
        let epoch = u64::from(occupied);
        if occupied {
            assert_eq!(
                lease_report(&app, CLIENT, 0, Some(Uuid::new_v4()), Claim)["owner"],
                true
            );
        }
        let cancelled = Uuid::new_v4();
        overflow_revocations(&app, epoch, cancelled);
        for id in [cancelled, Uuid::new_v4()] {
            for request in [Claim, Force] {
                let late = lease_report(&app, OTHER, epoch, Some(id), request);
                assert_eq!(late["owner"], false);
                assert_eq!(late["available"], !occupied);
                assert_eq!(late["lease_epoch"], epoch + 1);
            }
        }
        assert_eq!(lock(&app.screen).lease, if occupied { CLIENT } else { "" });
        assert_eq!(
            lease_report(&app, OTHER, epoch + 1, Some(Uuid::new_v4()), Force)["owner"],
            true
        );
    }
}

#[test]
fn rollover_preserves_the_grant_for_both_named_and_epoch_only_owners() {
    use LeaseRequest::*;
    for id in [Some(Uuid::new_v4()), None] {
        let dir = tempfile::tempdir().unwrap();
        let app = Inner::new(dir.path().into()).unwrap();
        let granted = lease_report(&app, CLIENT, 0, id, Claim);
        assert_eq!(granted["lease_epoch"], 1);
        assert_eq!(granted["lease_start_epoch"], 1);
        overflow_revocations(&app, 1, Uuid::new_v4());
        // Use a full second window to exercise an owner more than one epoch behind.
        overflow_revocations(&app, 2, Uuid::new_v4());
        assert_eq!(lock(&app.screen).lease_epoch, 3);
        for request in [Claim, Force] {
            assert_eq!(lease_report(&app, CLIENT, 1, id, request)["owner"], false);
        }
        for invalid in [0, 4] {
            assert_eq!(
                lease_report(&app, CLIENT, invalid, None, Renew)["owner"],
                false
            );
            assert_eq!(
                lease_report(&app, CLIENT, invalid, None, Release)["available"],
                false
            );
        }
        for epoch in [1, 2, 3] {
            let renewed = lease_report(&app, CLIENT, epoch, id, Renew);
            assert_eq!(renewed["owner"], true);
            assert_eq!(renewed["lease_epoch"], 3);
            assert_eq!(renewed["lease_start_epoch"], granted["lease_start_epoch"]);
            assert_eq!(renewed["claim_id"], granted["claim_id"]);
            assert_eq!(renewed["media_version"], granted["media_version"]);
        }
        let released = lease_report(&app, CLIENT, 1, id, Release);
        assert_eq!(released["lease_epoch"], 4);
        assert_eq!(released["available"], true);
        assert_eq!(
            lease_report(&app, CLIENT, 4, Some(Uuid::new_v4()), Claim)["owner"],
            true
        );
        assert_eq!(lease_report(&app, CLIENT, 3, id, Renew)["owner"], false);
        assert_eq!(
            lease_report(&app, CLIENT, 3, id, Release)["available"],
            false
        );
    }
}
