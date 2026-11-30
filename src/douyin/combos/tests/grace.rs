use super::*;
use crate::douyin::pause;

fn grouped(count: u32, end: bool) -> Gift {
    let frame = json!({"method":"WebcastGiftMessage","groupId":"99","repeatCount":count,
        "repeatEnd":u8::from(end),"user":{"nickname":"grouped viewer"},"gift":{"name":"Rose"}});
    let Some(Event::Gift(gift)) = parse(&frame) else {
        panic!("expected gift")
    };
    gift
}

#[test]
fn unrelated_settlements_cannot_evict_idle_grouped_or_ungrouped_combos() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    let start = Instant::now();
    feed_updates(&mut combos, 1..=65, start);
    assert!(combos.feed(grouped(3, false), start).is_none());
    let idle = start + COMBO_IDLE;
    combos.flush_due(&app, idle);
    assert_eq!(combos.active.len(), 2);
    assert!(combos.credited.is_empty());
    assert!(combos.credit_order.is_empty());

    let at = idle + Duration::from_secs(1);
    for id in 0..=HISTORY as u64 {
        let other = anonymous_from(&format!("other-{id}"), Some(10_000 + id), 1, true);
        let end = combos.feed(other, at).unwrap();
        combos.deliver(&app, end, at);
    }
    assert_eq!(combos.credited.len(), HISTORY);
    assert_eq!(combos.credit_order.len(), HISTORY);
    assert_eq!(combos.next_due, Some(idle + ANONYMOUS_GRACE));

    for (gift, previous, thank) in [
        (anonymous(Some(66), 66, true), 65, "viewer · Rose"),
        (grouped(4, true), 3, "grouped viewer · Rose"),
    ] {
        let end = combos.feed(gift, at).unwrap();
        assert_eq!(end.credited, previous);
        combos.deliver(&app, end, at);
        assert_eq!(app.snapshot().events.back().unwrap().text, thank);
    }
    assert!(combos.active.is_empty());
    assert!(combos.next_due.is_none());
    assert_eq!(combos.credit_order.len(), HISTORY);
    Ok(())
}

#[test]
fn a_rejected_continuation_keeps_the_previously_delivered_total() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    let start = Instant::now();
    assert!(combos.feed(grouped(3, false), start).is_none());
    let at = start + COMBO_IDLE;
    combos.flush_due(&app, at);

    let mut invalid = grouped(4, true);
    invalid.viewer = Some("x".repeat(251));
    let end = combos.feed(invalid, at).unwrap();
    combos.deliver(&app, end, at);
    let end = combos.feed(grouped(5, true), at).unwrap();
    combos.deliver(&app, end, at);
    assert_eq!(
        event_texts(&app),
        ["grouped viewer · Rose×3", "grouped viewer · Rose×2"]
    );
    Ok(())
}

#[test]
fn standalone_after_original_expiry_preserves_an_open_continuations_replay_ids()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    let start = Instant::now();
    feed_updates(&mut combos, 1..=65, start);
    let idle = start + COMBO_IDLE;
    combos.flush_due(&app, idle);
    let expires = idle + ANONYMOUS_GRACE;
    let resume = expires - Duration::from_millis(1);
    let update = anonymous(Some(66), 66, false);
    let key = update.key.clone();
    assert!(combos.feed(update, resume).is_none());
    assert!(combos.active.is_empty());
    assert_eq!(combos.next_due, Some(resume + COMBO_IDLE));

    let at = expires + Duration::from_millis(1);
    let single = combos.feed(anonymous(Some(90), 1, true), at).unwrap();
    combos.deliver(&app, single, at);
    let (open, _) = &combos.open[&key];
    assert_eq!(open.credited, 65);
    assert_wire_ids(&combos, &open.wire_ids, 1..=66);
    assert_wire_ids(
        &combos,
        &combos.credited[&combos.digest(&key)].wire_ids,
        [90],
    );

    advance_wire_history(&mut combos, HISTORY);
    assert!(!combos.seen_messages.contains(&combos.digest("1")));
    assert!(combos.feed(anonymous(Some(1), 1, false), at).is_none());
    assert_eq!(combos.next_due, Some(resume + COMBO_IDLE));
    let end = combos.feed(anonymous(Some(67), 67, true), at).unwrap();
    combos.deliver(&app, end, at);
    assert_eq!(
        event_texts(&app),
        ["viewer · Rose×65", "viewer · Rose", "viewer · Rose×2"]
    );
    let settled = &combos.credited[&combos.digest(&key)];
    assert_wire_ids(&combos, &settled.wire_ids, (5..=66).chain([90, 67]));
    Ok(())
}

#[test]
fn grace_deadline_releases_a_large_history_and_keeps_the_last_64_in_wire_order()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    let start = Instant::now();
    feed_updates(&mut combos, (1..=10_000).rev(), start);
    let idle = start + COMBO_IDLE;
    combos.flush_due(&app, idle);
    let expires = idle + ANONYMOUS_GRACE;
    assert_eq!(combos.next_due, Some(expires));
    assert!(combos.due(expires - Duration::from_nanos(1)).is_empty());
    let (&key, active) = combos.active.iter().next().unwrap();
    assert_eq!(active.credit.wire_ids.by_hash.len(), 10_000);

    assert!(combos.due(expires).is_empty());
    assert!(combos.active.is_empty());
    assert!(combos.next_due.is_none());
    let settled = &combos.credited[&key];
    assert_eq!(settled.total, 10_000);
    assert_wire_ids(
        &combos,
        &settled.wire_ids,
        (1..=WIRE_IDS_PER_COMBO as u32).rev(),
    );
    assert!(settled.wire_ids.by_hash.capacity() < 10_000);
    assert_eq!(combos.credit_order, [key]);
    Ok(())
}

#[test]
fn expiry_and_disconnect_release_peak_combo_table_capacity() {
    let mut combos = Combos::default();
    let at = Instant::now();
    let expires = at + ANONYMOUS_GRACE;
    // Populate in bulk so the test measures a sweep without rescheduling 10,000 times.
    for id in 0..10_000 {
        let group = combos.digest(&format!("g{id}"));
        combos.active.insert(
            group,
            ActiveCredit {
                credit: Credit {
                    total: 1,
                    ..Default::default()
                },
                continue_until: expires,
            },
        );
    }
    combos.recompute_next_due();
    assert!(combos.active.capacity() >= 10_000);
    assert!(combos.due(expires).is_empty());
    assert!(combos.active.is_empty());
    assert!(combos.active.capacity() <= 256);
    assert_eq!(combos.credited.len(), HISTORY);

    for disconnect in [false, true] {
        for id in 0..10_000 {
            let gift = anonymous_from(&format!("viewer-{id}"), Some(id + 1), 1, false);
            combos.open.insert(gift.key.clone(), (gift, expires));
        }
        combos.recompute_next_due();
        assert!(combos.open.capacity() >= 10_000);
        let gifts = if disconnect {
            combos.drain()
        } else {
            combos.due(expires + COMBO_IDLE)
        };
        assert_eq!(gifts.len(), 10_000);
        assert!(combos.open.is_empty());
        assert!(combos.open.capacity() <= 256);
        assert!(combos.next_due.is_none());
    }
}

#[test]
fn normal_completions_release_peak_open_and_active_capacity() -> anyhow::Result<()> {
    for was_idle in [false, true] {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let mut combos = Combos::default();
        let at = Instant::now();
        for id in 1..=10_000 {
            let gift = anonymous_from(&format!("viewer-{id}"), Some(id), 1, false);
            if was_idle {
                combos.active.insert(
                    combos.digest(&gift.key),
                    ActiveCredit {
                        credit: Credit {
                            total: gift.count,
                            message: combos.digest(&gift.id),
                            ..Default::default()
                        },
                        continue_until: at + ANONYMOUS_GRACE,
                    },
                );
            } else {
                combos.open.insert(gift.key.clone(), (gift, at));
            }
        }
        combos.recompute_next_due();
        assert_eq!(combos.open.len() + combos.active.len(), 10_000);

        for id in 1..=10_000 {
            let end = anonymous_from(&format!("viewer-{id}"), Some(id + 10_000), 2, true);
            let gift = combos.feed(end, at).unwrap();
            assert_eq!(gift.credited, u32::from(was_idle));
            combos.deliver(&app, gift, at);
        }
        assert!(combos.open.is_empty() && combos.open.capacity() <= 256);
        assert!(combos.active.is_empty() && combos.active.capacity() <= 256);
        assert!(combos.next_due.is_none());
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn disconnected_pause_wakes_at_the_previous_rooms_grace_deadline() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos {
        room: "123".into(),
        ..Default::default()
    };
    let start = Instant::now();
    let gift = anonymous(Some(1), 3, false);
    let old_key = combos.digest(&gift.key);
    assert!(combos.feed(gift, start).is_none());
    combos.flush_open(&app, start);
    combos.room = "456".into();
    let expires = start + ANONYMOUS_GRACE;
    assert_eq!(combos.next_due, Some(expires));

    {
        let wait = pause(&app, &mut combos, None, Duration::from_secs(3600));
        tokio::pin!(wait);
        assert!(futures_util::poll!(&mut wait).is_pending());
        tokio::time::sleep_until(expires).await;
        assert!(futures_util::poll!(&mut wait).is_pending());
    }
    assert!(combos.active.is_empty());
    assert!(combos.next_due.is_none());
    assert_eq!(combos.credited[&old_key].total, 3);
    assert_eq!(event_texts(&app), ["viewer · Rose×3"]);
    Ok(())
}
