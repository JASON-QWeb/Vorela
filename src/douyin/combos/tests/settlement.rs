use super::*;

#[tokio::test(start_paused = true)]
async fn a_terminal_gift_flushes_an_overdue_open_combo_before_merging() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    handle(&app, &mut combos, Event::Gift(anonymous(Some(1), 3, false)));
    tokio::time::advance(COMBO_IDLE).await;
    handle(&app, &mut combos, Event::Gift(anonymous(Some(2), 1, true)));
    assert_eq!(event_texts(&app), ["viewer · Rose×3", "viewer · Rose"]);
    Ok(())
}

#[test]
fn ungrouped_late_end_credits_the_delta_and_the_next_round_is_independent() -> anyhow::Result<()> {
    for first_id in [None, Some(10)] {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let mut combos = Combos::default();
        let start = Instant::now();
        assert!(combos.feed(anonymous(first_id, 1, false), start).is_none());
        combos.flush_due(&app, start + COMBO_IDLE);
        let late = start + Duration::from_millis(3250);
        let end_id = first_id.map(|id| id + 1);
        let end = combos.feed(anonymous(end_id, 4, true), late).unwrap();
        combos.deliver(&app, end, late);
        if end_id.is_some() {
            assert!(combos.feed(anonymous(end_id, 4, true), late).is_none());
        }
        assert!(combos.feed(anonymous(Some(12), 1, false), late).is_none());
        let next = combos.feed(anonymous(Some(13), 4, true), late).unwrap();
        combos.deliver(&app, next, late);
        let single = combos.feed(anonymous(Some(14), 1, true), late).unwrap();
        combos.deliver(&app, single, late);
        let view = app.snapshot();
        assert_eq!(
            view.events
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            [
                "viewer · Rose",
                "viewer · Rose×3",
                "viewer · Rose×4",
                "viewer · Rose"
            ]
        );
    }
    Ok(())
}

#[test]
fn a_fresh_ungrouped_start_after_an_idle_flush_resets_its_baseline() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    let start = Instant::now();
    assert!(combos.feed(anonymous(Some(1), 1, false), start).is_none());
    combos.flush_due(&app, start + COMBO_IDLE);
    let at = start + Duration::from_millis(3300);
    assert!(combos.feed(anonymous(Some(2), 1, false), at).is_none());
    let credit = combos.credited.values().next().unwrap();
    assert!(combos.active.is_empty());
    assert_wire_ids(&combos, &credit.wire_ids, [1]);
    let end = combos.feed(anonymous(Some(3), 4, true), at).unwrap();
    combos.deliver(&app, end, at);
    assert_eq!(
        app.snapshot().events.back().unwrap().text,
        "viewer · Rose×4"
    );
    Ok(())
}

#[test]
fn fresh_combo_completion_retires_the_idle_baseline_for_the_next_terminal_gift()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    let start = Instant::now();
    let at = start + COMBO_IDLE;
    assert!(combos.feed(anonymous(Some(1), 3, false), start).is_none());
    combos.flush_due(&app, at);

    assert!(combos.feed(anonymous(Some(2), 1, false), at).is_none());
    for (id, count) in [(3, 2), (4, 4)] {
        let end = combos.feed(anonymous(Some(id), count, true), at).unwrap();
        combos.deliver(&app, end, at);
    }
    let view = app.snapshot();
    assert_eq!(
        view.events
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["viewer · Rose×3", "viewer · Rose×2", "viewer · Rose×4"]
    );
    Ok(())
}

#[test]
fn replacing_an_open_continuation_retires_its_idle_baseline() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    let start = Instant::now();
    let at = start + COMBO_IDLE;
    let idle = anonymous(Some(1), 3, false);
    let key = combos.digest(&idle.key);
    assert!(combos.feed(idle, start).is_none());
    combos.flush_due(&app, at);

    assert!(combos.feed(anonymous(Some(2), 5, false), at).is_none());
    assert!(!combos.active.contains_key(&key));
    let (open, _) = combos.open.values().next().unwrap();
    assert_eq!(open.credited, 3);
    assert_wire_ids(&combos, &open.wire_ids, [1, 2]);
    let replaced = combos.feed(anonymous(Some(3), 2, false), at).unwrap();
    assert_eq!(replaced.credited, 3);
    assert_wire_ids(&combos, &replaced.wire_ids, [1, 2]);
    combos.deliver(&app, replaced, at);
    assert_wire_ids(&combos, &combos.credited[&key].wire_ids, [1, 2]);
    Ok(())
}

#[test]
fn ungrouped_resets_settle_an_open_round_and_expired_history_starts_fresh() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let mut combos = Combos::default();
    let start = Instant::now();
    assert!(combos.feed(anonymous(Some(1), 3, false), start).is_none());
    let first = combos.feed(anonymous(Some(2), 1, false), start).unwrap();
    combos.deliver(&app, first, start);
    combos.flush_due(&app, start + COMBO_IDLE);
    let after_grace = start + COMBO_IDLE + ANONYMOUS_GRACE + Duration::from_secs(1);
    let later = combos
        .feed(anonymous(Some(3), 5, true), after_grace)
        .unwrap();
    let credit = combos.credited.values().next().unwrap();
    assert!(combos.active.is_empty());
    assert_wire_ids(&combos, &credit.wire_ids, [1, 2]);
    combos.deliver(&app, later, after_grace);
    let view = app.snapshot();
    assert_eq!(
        view.events
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["viewer · Rose×3", "viewer · Rose", "viewer · Rose×5"]
    );
    Ok(())
}

#[test]
fn late_combo_ends_credit_only_the_increment_and_replays_do_not_count_twice() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let app = crate::state::Inner::new(dir.path().into())?;
    let gift = |count, end| {
        let Some(Event::Gift(gift)) = parse(&json!({"method":"WebcastGiftMessage","groupId":"99",
            "repeatCount":count,"repeatEnd":end,"user":{"nickname":"viewer"},"gift":{"name":"Rose"}}))
        else {
            panic!("expected gift")
        };
        gift
    };
    let start = Instant::now();
    let mut combos = Combos {
        room: "123".into(),
        ..Default::default()
    };
    assert!(combos.feed(gift(1, 0), start).is_none());
    combos.flush_due(&app, start + COMBO_IDLE);
    let late = start + Duration::from_millis(3250);
    for total in [4, 4, 2] {
        let item = combos.feed(gift(total, 1), late).unwrap();
        combos.deliver(&app, item, late);
    }
    let snapshot = app.snapshot();
    assert_eq!(
        snapshot
            .events
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["viewer · Rose", "viewer · Rose×3"]
    );
    assert_eq!(snapshot.metrics.inputs, 2);
    combos.room = "456".into();
    combos.deliver(&app, gift(2, 1), late);
    assert_eq!(
        app.snapshot().events.back().unwrap().text,
        "viewer · Rose×2"
    );
    Ok(())
}
