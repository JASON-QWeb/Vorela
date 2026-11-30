use super::{COMBO_IDLE, Gift, Instant};
use crate::{audience, state::App};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque, hash_map::Entry},
    hash::Hash,
    time::Duration,
};

type IdHash = sha2::digest::Output<Sha256>;
type SequencedId = (u64, IdHash);
const HISTORY: usize = 2048;
const WIRE_IDS_PER_COMBO: usize = 64;
const ANONYMOUS_GRACE: Duration = Duration::from_secs(30);

fn shrink_if_sparse<K: Eq + Hash, V>(map: &mut HashMap<K, V>) {
    let capacity = map.capacity();
    if capacity > 128 && map.len() <= capacity / 4 {
        map.shrink_to(64);
    }
}

#[derive(Default)]
pub(super) struct WireIds {
    by_hash: HashSet<IdHash>,
    by_sequence: BTreeMap<u64, IdHash>,
}

impl WireIds {
    fn contains(&self, hash: &IdHash) -> bool {
        self.by_hash.contains(hash)
    }

    fn record(&mut self, ids: impl IntoIterator<Item = SequencedId>) {
        for (sequence, hash) in ids {
            self.by_sequence.insert(sequence, hash);
            self.by_hash.insert(hash);
        }
    }

    fn record_recent(&mut self, ids: Self) {
        // An independent gift can settle before older open updates. Keep the latest by wire order.
        self.record(ids.by_sequence.into_iter().rev().take(WIRE_IDS_PER_COMBO));
        while self.by_sequence.len() > WIRE_IDS_PER_COMBO {
            let (_, hash) = self.by_sequence.pop_first().unwrap();
            self.by_hash.remove(&hash);
        }
    }
}

impl Gift {
    fn with_wire_id(mut self, id: Option<SequencedId>) -> Self {
        self.wire_ids.record(id);
        self
    }
}

#[derive(Default)]
struct Credit {
    total: u32,
    message: IdHash,
    wire_ids: WireIds,
}
impl Credit {
    fn matches(&self, message: IdHash, total: u32) -> bool {
        self.message == message && self.total == total
    }
}

struct ActiveCredit {
    credit: Credit,
    continue_until: Instant,
}

/// Open batches are flushed on idle or disconnect. Credited totals survive reconnects.
#[derive(Default)]
pub(super) struct Combos {
    pub(super) room: String,
    // Idle-flushed combos retain their full history until resumed, replaced or expired.
    active: HashMap<IdHash, ActiveCredit>,
    credited: HashMap<IdHash, Credit>,
    credit_order: VecDeque<IdHash>,
    seen_messages: HashSet<IdHash>,
    message_order: VecDeque<IdHash>,
    message_sequence: u64,
    open: HashMap<String, (Gift, Instant)>,
    pub(super) next_due: Option<Instant>,
}
impl Combos {
    fn digest(&self, id: &str) -> IdHash {
        Sha256::new()
            .chain_update(&self.room)
            .chain_update(b"/")
            .chain_update(id)
            .finalize()
    }

    fn remember_message(&mut self, msg_id: &str) -> Option<SequencedId> {
        let id = self.digest(msg_id);
        if !self.seen_messages.insert(id) {
            return None;
        }
        self.message_order.push_back(id);
        if self.message_order.len() > HISTORY {
            self.seen_messages
                .remove(&self.message_order.pop_front().unwrap());
        }
        self.message_sequence += 1;
        Some((self.message_sequence, id))
    }

    fn settle(&mut self, group: IdHash, credit: Credit) {
        let settled = match self.credited.entry(group) {
            Entry::Occupied(entry) => {
                if let Some(index) = self.credit_order.iter().rposition(|id| *id == group) {
                    self.credit_order.remove(index);
                }
                entry.into_mut()
            }
            Entry::Vacant(entry) => entry.insert(Credit::default()),
        };
        settled.total = credit.total;
        settled.message = credit.message;
        settled.wire_ids.record_recent(credit.wire_ids);
        self.credit_order.push_back(group);
        if self.credit_order.len() > HISTORY {
            self.credited
                .remove(&self.credit_order.pop_front().unwrap());
        }
    }

    fn credits_for(&self, group: &IdHash) -> impl Iterator<Item = &Credit> {
        self.active
            .get(group)
            .map(|active| &active.credit)
            .into_iter()
            .chain(self.credited.get(group))
    }

    pub(super) fn deliver(&mut self, app: &App, mut gift: Gift, at: Instant) {
        let key = std::mem::take(&mut gift.key);
        let group = self.digest(&key);
        let message = self.digest(&gift.id);
        let total = gift.count;
        let grouped = gift.grouped;
        let previous = if grouped {
            self.credits_for(&group)
                .fold(gift.credited, |previous, credit| previous.max(credit.total))
        } else {
            gift.credited
        };
        let mut end = gift.end;
        let mut credit = Credit {
            total: total.max(previous),
            message,
            wire_ids: std::mem::take(&mut gift.wire_ids),
        };
        if total > previous {
            let replay = !grouped && self.credits_for(&group).any(|c| c.matches(message, total));
            gift.count = total - previous;
            gift.id = format!("gift-{message:x}-{total}");
            if replay
                || !audience::receive(app, gift.incoming(), "douyin")
                    .is_ok_and(|received| received || grouped)
            {
                if previous == 0 {
                    return;
                }
                // A retry can continue from the last delivery until a fresh round takes its place.
                credit.total = previous;
                end = self.open.contains_key(&key);
            }
        }
        if end {
            self.settle(group, credit);
            if grouped && self.active.remove(&group).is_some() {
                self.recompute_next_due();
            }
        } else {
            self.active.insert(
                group,
                ActiveCredit {
                    credit,
                    continue_until: at + ANONYMOUS_GRACE,
                },
            );
            self.recompute_next_due();
        }
    }

    fn is_ungrouped_replay(
        &self,
        gift: &Gift,
        group: &IdHash,
        wire_id: Option<SequencedId>,
    ) -> bool {
        let wire_hash = wire_id.map(|(_, hash)| hash);
        self.credits_for(group).any(|credit| {
            wire_hash.is_some_and(|id| credit.wire_ids.contains(&id))
                || (credit.total == gift.count && credit.message == self.digest(&gift.id))
        }) || wire_hash.is_some_and(|id| {
            self.open
                .get(&gift.key)
                .is_some_and(|(g, _)| g.wire_ids.contains(&id))
        })
    }

    fn resume(&mut self, group: IdHash, gift: &mut Gift) {
        let Entry::Occupied(active) = self.active.entry(group) else {
            if gift.grouped
                && let Some(settled) = self.credited.get(&group)
            {
                gift.credited = settled.total;
            }
            return;
        };
        if gift.grouped || gift.count > active.get().credit.total {
            let credit = active.remove().credit;
            gift.credited = credit.total;
            gift.wire_ids = credit.wire_ids;
        } else if !gift.end {
            // A fresh start replaces the idle combo. A standalone end leaves it waiting.
            let credit = active.remove().credit;
            self.settle(group, credit);
        }
    }

    /// Adds one gift message and returns any combo completed by this message.
    pub(super) fn feed(&mut self, mut gift: Gift, at: Instant) -> Option<Gift> {
        let wire_id = match gift.msg_id.take() {
            Some(id) => Some(self.remember_message(&id)?),
            None => None,
        };
        let group = self.digest(&gift.key);
        if let Entry::Occupied(active) = self.active.entry(group)
            && active.get().continue_until <= at
        {
            let expired = active.remove();
            self.settle(group, expired.credit);
            self.recompute_next_due();
        }
        if !gift.grouped && self.is_ungrouped_replay(&gift, &group, wire_id) {
            return None;
        }
        let wire_id = wire_id.filter(|_| !gift.grouped);
        let end = gift.end;
        let key = gift.key.clone();
        let finished = match self.open.get_mut(&key) {
            Some((open, last)) => {
                let independent = wire_id.is_some() && gift.count <= open.credited;
                if independent && end {
                    // This single gift can settle while the increasing series awaits its end.
                    return Some(gift.with_wire_id(wire_id));
                }
                *last = at;
                if independent
                    || (!gift.grouped
                        && !end
                        && gift.count == 1
                        && open.count > 1
                        && open.id != gift.id)
                {
                    let mut finished = std::mem::replace(open, gift.with_wire_id(wire_id));
                    finished.end = true;
                    Some(finished)
                } else {
                    if end && !open.grouped {
                        open.id = gift.id;
                    }
                    open.end = end;
                    open.count = open.count.max(gift.count);
                    open.wire_ids.record(wire_id);
                    end.then(|| self.open.remove(&key).unwrap().0)
                }
            }
            None => {
                self.resume(group, &mut gift);
                gift.wire_ids.record(wire_id);
                if end {
                    Some(gift)
                } else {
                    self.open.insert(key, (gift, at));
                    None
                }
            }
        };
        self.recompute_next_due();
        finished
    }

    fn recompute_next_due(&mut self) {
        shrink_if_sparse(&mut self.open);
        shrink_if_sparse(&mut self.active);
        self.next_due = self
            .open
            .values()
            .map(|(_, last)| *last + COMBO_IDLE)
            .chain(self.active.values().map(|a| a.continue_until))
            .min();
    }

    /// Compact expired replay history and return combos ready for an idle flush.
    pub(super) fn due(&mut self, at: Instant) -> Vec<Gift> {
        if self.next_due.is_none_or(|deadline| deadline > at) {
            return Vec::new();
        }
        let expired: Vec<_> = self
            .active
            .extract_if(|_, a| a.continue_until <= at)
            .collect();
        for (group, active) in expired {
            self.settle(group, active.credit);
        }
        let due = self
            .open
            .extract_if(|_, (_, last)| at.duration_since(*last) >= COMBO_IDLE)
            .map(|(_, (g, _))| g)
            .collect();
        self.recompute_next_due();
        due
    }

    pub(super) fn flush_due(&mut self, app: &App, at: Instant) {
        for gift in self.due(at) {
            self.deliver(app, gift, at);
        }
    }

    pub(super) fn drain(&mut self) -> Vec<Gift> {
        let open = self.open.drain().map(|(_, (g, _))| g).collect();
        self.recompute_next_due();
        open
    }

    pub(super) fn flush_open(&mut self, app: &App, at: Instant) {
        for gift in self.drain() {
            self.deliver(app, gift, at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::douyin::{Event, handle, parse};
    use serde_json::json;
    use std::time::Duration;

    fn anonymous(msg: Option<u64>, count: u32, end: bool) -> Gift {
        anonymous_from("viewer", msg, count, end)
    }

    fn anonymous_from(sender: &str, msg: Option<u64>, count: u32, end: bool) -> Gift {
        let payload = json!({"method":"WebcastGiftMessage","common":{"msgId":msg},
            "repeatCount":count,"repeatEnd":u8::from(end),"user":{"nickname":sender},"gift":{"name":"Rose"}});
        let Some(Event::Gift(gift)) = parse(&payload) else {
            panic!("expected gift")
        };
        gift
    }

    fn feed_updates(combos: &mut Combos, ids: impl IntoIterator<Item = u32>, at: Instant) {
        for (index, id) in ids.into_iter().enumerate() {
            let update = anonymous(Some(id.into()), index as u32 + 1, false);
            assert!(combos.feed(update, at).is_none());
        }
    }

    fn advance_wire_history(combos: &mut Combos, count: usize) {
        for id in 0..count {
            assert!(
                combos
                    .remember_message(&format!("unrelated-{id}"))
                    .is_some()
            );
        }
    }

    fn event_texts(app: &App) -> Vec<String> {
        app.snapshot().events.into_iter().map(|e| e.text).collect()
    }

    fn assert_wire_ids(combos: &Combos, ids: &WireIds, expected: impl IntoIterator<Item = u32>) {
        let expected: Vec<_> = expected
            .into_iter()
            .map(|id| combos.digest(&id.to_string()))
            .collect();
        assert!(ids.by_sequence.values().eq(&expected));
        assert_eq!(ids.by_hash, expected.into_iter().collect());
    }

    #[test]
    fn new_ungrouped_gifts_at_or_below_the_idle_total_are_credited_in_full() -> anyhow::Result<()> {
        for (previous, count, expected) in [
            (1, 1, ["viewer · Rose", "viewer · Rose"]),
            (3, 3, ["viewer · Rose×3", "viewer · Rose×3"]),
            (3, 2, ["viewer · Rose×3", "viewer · Rose×2"]),
        ] {
            let dir = tempfile::tempdir()?;
            let app = crate::state::Inner::new(dir.path().into())?;
            let mut combos = Combos::default();
            let start = Instant::now();
            assert!(
                combos
                    .feed(anonymous(Some(10), previous, false), start)
                    .is_none()
            );
            combos.flush_due(&app, start + COMBO_IDLE);
            let at = start + Duration::from_millis(3250);
            let single = combos.feed(anonymous(Some(11), count, true), at).unwrap();
            combos.deliver(&app, single, at);
            let view = app.snapshot();
            assert_eq!(
                view.events
                    .iter()
                    .map(|e| e.text.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn standalone_end_between_an_idle_flush_and_its_late_end_keeps_the_baseline()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let mut combos = Combos::default();
        let start = Instant::now();

        assert!(combos.feed(anonymous(Some(1), 1, false), start).is_none());
        combos.flush_due(&app, start + Duration::from_secs(3));
        for (millis, id, count) in [(3140, 2, 1), (3250, 3, 4), (3500, 4, 4)] {
            let at = start + Duration::from_millis(millis);
            let end = combos.feed(anonymous(Some(id), count, true), at).unwrap();
            combos.deliver(&app, end, at);
        }

        let view = app.snapshot();
        assert_eq!(
            view.events
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            [
                "viewer · Rose",
                "viewer · Rose",
                "viewer · Rose×3",
                "viewer · Rose×4"
            ]
        );
        Ok(())
    }

    #[test]
    fn standalone_end_near_expiry_keeps_the_original_continuation_deadline() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let mut combos = Combos::default();
        let start = Instant::now();
        let first = anonymous(Some(1), 3, false);
        let key = combos.digest(&first.key);
        assert!(combos.feed(first, start).is_none());
        combos.flush_due(&app, start + COMBO_IDLE);
        let expires = combos.active[&key].continue_until;
        for (id, millis_before_expiry) in [(2, 2), (3, 1)] {
            let at = expires - Duration::from_millis(millis_before_expiry);
            let single = combos.feed(anonymous(Some(id), 1, true), at).unwrap();
            combos.deliver(&app, single, at);
        }
        assert_eq!(combos.active[&key].continue_until, expires);

        let end = combos.feed(anonymous(Some(4), 4, true), expires).unwrap();
        combos.deliver(&app, end, expires);
        let view = app.snapshot();
        assert_eq!(
            view.events
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            [
                "viewer · Rose×3",
                "viewer · Rose",
                "viewer · Rose",
                "viewer · Rose×4"
            ]
        );
        Ok(())
    }

    #[test]
    fn an_independent_single_during_a_continuation_preserves_both_totals() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let mut combos = Combos::default();
        let at = Instant::now();
        assert!(combos.feed(anonymous(Some(1), 1, false), at).is_none());
        combos.flush_due(&app, at + COMBO_IDLE);
        let at = at + Duration::from_millis(3250);
        assert!(combos.feed(anonymous(Some(2), 3, false), at).is_none());
        for (id, count) in [(3, 1), (4, 4)] {
            let done = combos.feed(anonymous(Some(id), count, true), at).unwrap();
            combos.deliver(&app, done, at);
        }
        advance_wire_history(&mut combos, HISTORY);
        for id in 1..=4 {
            assert!(combos.feed(anonymous(Some(id), 1, true), at).is_none());
        }
        assert_eq!(
            event_texts(&app),
            ["viewer · Rose", "viewer · Rose", "viewer · Rose×3"]
        );
        Ok(())
    }

    #[test]
    fn refreshed_idle_credit_survives_eviction_from_a_full_history() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let mut combos = Combos::default();
        handle(&app, &mut combos, Event::Gift(anonymous(Some(1), 1, true)));
        for id in 2..=HISTORY as u64 {
            let gift = anonymous_from(&format!("other-{id}"), Some(id), 1, true);
            handle(&app, &mut combos, Event::Gift(gift));
        }
        assert_eq!(combos.credited.len(), HISTORY);

        let start = Instant::now();
        let at = start + COMBO_IDLE;
        let id = HISTORY as u64 + 1;
        assert!(combos.feed(anonymous(Some(id), 3, false), start).is_none());
        combos.flush_due(&app, at);
        for gift in [
            anonymous_from("another", Some(id + 1), 1, true),
            anonymous(Some(id + 2), 4, true),
        ] {
            let end = combos.feed(gift, at).unwrap();
            combos.deliver(&app, end, at);
        }
        let view = app.snapshot();
        assert_eq!(
            view.events
                .iter()
                .map(|e| e.text.as_str())
                .filter(|text| text.starts_with("viewer · "))
                .collect::<Vec<_>>(),
            ["viewer · Rose×3", "viewer · Rose"]
        );
        assert_eq!(combos.credited.len(), HISTORY);
        assert_eq!(combos.credit_order.len(), HISTORY);
        Ok(())
    }

    #[test]
    fn old_replays_leave_the_new_open_combo_and_its_idle_deadline_intact() -> anyhow::Result<()> {
        for (other_messages, replay_end) in [(0, true), (HISTORY, true), (HISTORY, false)] {
            let dir = tempfile::tempdir()?;
            let app = crate::state::Inner::new(dir.path().into())?;
            let mut combos = Combos::default();
            let start = Instant::now();
            let end = combos.feed(anonymous(Some(10), 4, true), start).unwrap();
            combos.deliver(&app, end, start);
            advance_wire_history(&mut combos, other_messages);
            assert!(combos.feed(anonymous(Some(11), 1, false), start).is_none());
            let replay = anonymous(Some(10), 4, replay_end);
            assert!(
                combos
                    .feed(replay, start + Duration::from_secs(1))
                    .is_none()
            );
            combos.flush_due(&app, start + COMBO_IDLE);
            assert_eq!(event_texts(&app), ["viewer · Rose×4", "viewer · Rose"]);
        }
        Ok(())
    }

    #[test]
    fn replay_after_wire_id_eviction_preserves_the_idle_continuation() -> anyhow::Result<()> {
        let updates = [(10, 1), (11, 3)];
        for (frames, (replay_id, replay_count)) in [
            (&updates[..], updates[0]),
            (&updates[..], updates[1]),
            (&updates[1..], updates[1]),
        ] {
            let dir = tempfile::tempdir()?;
            let app = crate::state::Inner::new(dir.path().into())?;
            let mut combos = Combos::default();
            let start = Instant::now();
            for &(id, count) in frames {
                let update = anonymous(Some(id), count, false);
                assert!(combos.feed(update, start).is_none());
            }
            let at = start + COMBO_IDLE;
            combos.flush_due(&app, at);
            advance_wire_history(&mut combos, HISTORY);
            let replay = anonymous(Some(replay_id), replay_count, false);
            assert!(combos.feed(replay, at).is_none());
            assert!(combos.open.is_empty());
            assert_eq!(combos.next_due, Some(at + ANONYMOUS_GRACE));
            let end = combos.feed(anonymous(Some(12), 4, true), at).unwrap();
            combos.deliver(&app, end, at);
            assert_eq!(
                event_texts(&app),
                ["viewer · Rose×3", "viewer · Rose"],
                "replayed update {replay_id}"
            );
        }
        Ok(())
    }

    #[test]
    fn open_and_credited_combos_keep_the_most_recent_wire_ids() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let mut combos = Combos::default();
        let start = Instant::now();
        assert!(combos.feed(anonymous(Some(1), 1, false), start).is_none());
        let start = start + COMBO_IDLE;
        combos.flush_due(&app, start);
        let last = WIRE_IDS_PER_COMBO as u32 + 2;
        for id in 2..=last {
            let update = anonymous(Some(id.into()), id, false);
            assert!(combos.feed(update, start).is_none());
        }
        let (open, _) = combos.open.values().next().unwrap();
        let group = combos.digest(&open.key);
        assert_wire_ids(&combos, &open.wire_ids, 1..=last);

        advance_wire_history(&mut combos, HISTORY);
        for count in [2, last] {
            let replay = anonymous(Some(count.into()), count, false);
            assert!(
                combos
                    .feed(replay, start + Duration::from_secs(1))
                    .is_none()
            );
        }
        // This standalone end settles before the open updates that preceded it.
        let single_id = last + 1;
        let single = anonymous(Some(single_id.into()), 1, true);
        let at = start + Duration::from_secs(2);
        let single = combos.feed(single, at).unwrap();
        combos.deliver(&app, single, at);
        let at = start + COMBO_IDLE;
        combos.flush_due(&app, at);
        assert_eq!(combos.next_due, Some(at + ANONYMOUS_GRACE));
        assert_wire_ids(&combos, &combos.active[&group].credit.wire_ids, 1..=last);
        assert_wire_ids(&combos, &combos.credited[&group].wire_ids, [single_id]);

        // Both settlements keep the latest IDs across the two histories in wire order.
        for (id, count) in [(last + 2, last + 1), (last + 3, 1)] {
            let end = combos
                .feed(anonymous(Some(id.into()), count, true), at)
                .unwrap();
            combos.deliver(&app, end, at);
            let credit = &combos.credited[&group];
            assert!(!combos.active.contains_key(&group));
            let oldest = id + 1 - WIRE_IDS_PER_COMBO as u32;
            assert_wire_ids(&combos, &credit.wire_ids, oldest..=id);
        }
        Ok(())
    }

    #[test]
    fn message_history_uses_wire_ids_per_room_and_evicts_the_oldest() {
        let named = |msg, count, end| {
            let Some(Event::Gift(gift)) = parse(&json!({"method":"WebcastGiftMessage",
                "common":{"msgId":msg},"groupId":99,"repeatCount":count,"repeatEnd":end,
                "user":{"nickname":"viewer"},"gift":{"name":"Rose"}}))
            else {
                panic!("expected gift")
            };
            gift
        };
        let mut combos = Combos {
            room: "123".into(),
            ..Default::default()
        };
        let at = Instant::now();
        assert!(combos.feed(named(1, 1, 0), at).is_none());
        assert_eq!(combos.feed(named(2, 4, 1), at).unwrap().count, 4);
        assert!(combos.feed(named(2, 4, 1), at).is_none());
        combos.room = "456".into();
        assert!(combos.feed(named(2, 4, 1), at).is_some());
        combos.room = "123".into();
        advance_wire_history(&mut combos, HISTORY);
        assert_eq!(combos.seen_messages.len(), HISTORY);
        assert_eq!(combos.message_order.len(), HISTORY);
        assert!(combos.remember_message("2").is_some());
    }

    #[test]
    fn long_idle_combo_credits_only_the_terminal_increment_after_a_wire_replay()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let mut combos = Combos::default();
        let start = Instant::now();
        for count in 1..=65 {
            let update = anonymous(Some(u64::from(count)), count, false);
            assert!(combos.feed(update, start).is_none());
        }
        let at = start + COMBO_IDLE;
        combos.flush_due(&app, at);
        advance_wire_history(&mut combos, HISTORY);
        assert!(combos.feed(anonymous(Some(1), 1, false), at).is_none());
        let end = combos.feed(anonymous(Some(66), 66, true), at).unwrap();
        combos.deliver(&app, end, at);
        assert_eq!(event_texts(&app), ["viewer · Rose×65", "viewer · Rose"]);
        let credit = combos.credited.values().next().unwrap();
        assert!(combos.active.is_empty());
        assert_wire_ids(&combos, &credit.wire_ids, 3..=66);
        Ok(())
    }

    #[test]
    fn standalone_gifts_preserve_the_idle_continuation_after_wire_replays() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let mut combos = Combos::default();
        let start = Instant::now();
        for count in [1, 3] {
            let update = anonymous(Some(u64::from(count)), count, false);
            assert!(combos.feed(update, start).is_none());
        }
        let at = start + COMBO_IDLE;
        combos.flush_due(&app, at);
        assert_eq!(event_texts(&app), ["viewer · Rose×3"]);
        let (&group, active) = combos.active.iter().next().unwrap();
        let deadline = active.continue_until;
        for id in 4..=67 {
            let single = combos.feed(anonymous(Some(id), 1, true), at).unwrap();
            combos.deliver(&app, single, at);
        }
        let active = &combos.active[&group];
        assert_eq!(active.credit.total, 3);
        assert_eq!(active.continue_until, deadline);
        assert_wire_ids(&combos, &active.credit.wire_ids, [1, 3]);
        assert_wire_ids(&combos, &combos.credited[&group].wire_ids, 4..=67);
        advance_wire_history(&mut combos, HISTORY);
        for count in [1, 3] {
            let replay = anonymous(Some(u64::from(count)), count, false);
            assert!(combos.feed(replay, at).is_none());
        }
        let end = combos.feed(anonymous(Some(68), 4, true), at).unwrap();
        combos.deliver(&app, end, at);
        let events = event_texts(&app);
        assert_eq!(events.len(), 66);
        assert_eq!(events.last().unwrap(), "viewer · Rose");
        assert!(events[1..65].iter().all(|gift| gift == "viewer · Rose"));
        let credit = &combos.credited[&group];
        assert!(combos.active.is_empty());
        assert_wire_ids(&combos, &credit.wire_ids, 5..=68);
        Ok(())
    }

    mod grace;
    mod settlement;
    mod socket;
}
