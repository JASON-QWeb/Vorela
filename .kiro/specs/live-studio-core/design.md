# Live Studio session design

## Desk and stage (1)

The desk in `web/studio.js` posts to `/api/preview` for a line or `/api/preview/reply` for a reply, then plays the response in its audio element. The handlers in `src/api.rs` and `src/api/reply.rs` call synthesis or reply preparation directly, so rehearsal works while Vidu is idle.

`POST /api/obs` calls `src/obs.rs` to configure the scene `Vorela · 数字人` and browser source `Vorela · 舞台输出`. A new source uses the OBS base canvas dimensions and routes audio through OBS. Setup checks for conflicting names and reapplies the audio monitor setting on reuse.

`src/output.rs` grants the stage lease to one viewer. `POST /api/soundcheck` checks for a recent stage heartbeat and an idle session. `src/soundcheck.rs` checks the session again after synthesis. The owning player in `web/stage.js` sends the receipt when playback ends. The operator can listen back to a local OBS recording to verify the captured mix.

## Billable session (2, 3)

1. `web/studio.js` reads the current settings and posts the confirmed terms to `POST /api/start`. Under the settings gate, `src/session.rs` checks any supplied terms and excludes overlapping runs. `src/vidu.rs` prefers a saved avatar ID and otherwise reads the portrait.
2. Before dispatching creation, the supervisor writes `open-session.json` in the app data directory and starts the deadline. It records the returned session ID and makes the managed RTC credentials available to the stage. A ready acknowledgment on the signaling socket in `src/wire.rs` moves the run to `live`. Reconnects reuse that ID.
3. `POST /api/stop` and the deadline cancel the run. Once an ID is known, the supervisor checks Vidu's status and requests closure as needed. `POST /api/obs/stream` controls the OBS output independently.
4. On confirmed end, `src/session.rs` appends and syncs the report in the app data file `sessions.jsonl`, then removes the journal. `src/vidu/settlement.rs` validates the cloud figures. `web/studio-session.js` displays the running estimate and the returned charge separately.
5. `src/state.rs` restores the `unconfirmed` phase if the journal survives a restart. `POST /api/recover` rechecks a known ID. If the ID is missing, the desk directs the operator to check Vidu. Its explicit confirmation action archives the journal.

## Performance controls (4)

| Cue | Path to the stage |
| --- | --- |
| Lines and replies | `POST /api/command` maps `say` and `reply` to jobs. `src/speech/queue.rs` holds the offers and `src/speech.rs` plays them in sequence. An interrupt advances the queue epoch so earlier audio and pending offers cannot play later. |
| Songs | `POST /api/tracks/{value}` queues the selected track by ID. A matching audience request in `src/audience.rs` or a scheduled selection in `src/director.rs` can queue the same job. `src/speech/song.rs` coordinates the song, action cues, and post-song gift handling. |
| Dance clips | `POST /api/dances/{id}` in `src/dance.rs` starts stage playback for a catalog clip. It requires a stage and rejects a start during singing. `web/stage-dance.js` reports playback and completion. The desk can also end the current playback via `POST /api/dances/stop/{id}`. |
| Product showcase | `POST /api/reference/{kind}` with `object` sends a reference-image switch onto the session wire. The desk sends `remove_reference` through `/api/command` to take it down. Product narration uses `say` and viewer questions use `reply`. |
