# Live Studio implementation tasks

- [x] 1. Connect desk rehearsal and stage audition to their respective players. The handlers are in `src/api.rs`, `src/api/reply.rs`, and `src/soundcheck.rs`. Reply-preview input and routing are exercised in `src/api/tests.rs`. Covers 1.1 and 1.3.
- [x] 2. Configure the OBS scene, browser source, monitoring, and stream controls in `src/obs.rs`. Route the single stage viewer through `src/output.rs`. Lease acquisition and handoff are exercised in `src/dance/tests/coordination.rs`. Covers 1.2 and 3.4.
- [x] 3. Tie desk confirmation to the saved session terms and run deadline. `src/api/tests/session_status.rs` checks stale terms and `tests/studio-session.test.mjs` checks the deadline, estimate, and settlement display. Covers 2.1, 2.2, 3.1, and 3.2.
- [x] 4. Journal creation, reconnect to the same ID, and recover uncertain sessions in `src/session.rs`. `src/session/tests.rs` exercises stop during creation, deadline expiry, and settlement. The shutdown test in `src/main.rs` checks the next launch's pending state. Covers 2.2, 2.3, 3.2, and 3.3.
- [x] 5. Coordinate speech, songs, and stage cuts. `src/speech/song.rs` tests policy changes during gift readout. `src/dance/tests/coordination.rs` checks interruption while dancing and `tests/stage-media.test.mjs` checks dance receipts and resumption. Covers 4.1–4.3 and 4.5.
- [x] 6. Connect the desk's reference picker and removal control in `web/studio.js` to the switch and removal signals in `src/api.rs`, alongside the existing speech commands. Covers 4.4.
