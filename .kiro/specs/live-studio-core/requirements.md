# Live Studio session requirements

The operator uses the desk in `web/studio.js`. The Vidu session and its recovery journal belong to `src/session.rs`.

## 1. Rehearsal and stage sound

- **1.1** WHEN an operator rehearses a line or a speakable reply with the local models, the desk SHALL play the synthesized WAV locally while Vidu stays idle.
- **1.2** WHEN OBS scene setup succeeds, Vorela SHALL attach or reuse the stage browser source and set its audio monitoring to Monitor and Output.
- **1.3** WHILE Vidu is idle and a stage holds a current lease, WHEN the operator runs a sound check with MLX voice, Vorela SHALL send synthesized audio to the stage and log completion on the first matching playback receipt.

## 2. Starting and reconnecting

- **2.1** WHEN the operator starts a session from the desk, the desk SHALL require a configured Vidu credential and portrait or avatar ID, then ask for confirmation of the saved time limit, estimated rate, and estimated total.
- **2.2** IF the submitted terms differ from the saved settings, a run already exists, or a previous session journal is unresolved, THEN Vorela SHALL reject the start before contacting Vidu to create a session.
- **2.3** WHEN signaling disconnects during a run, Vorela SHALL limit reconnection attempts to the existing session ID.

## 3. Ending and billing

- **3.1** WHEN the operator ends an established session or its time limit expires, Vorela SHALL begin shutdown and check with Vidu that the session has ended.
- **3.2** WHEN Vidu confirms the session has ended, Vorela SHALL record the session report with the available settlement fields before clearing its recovery journal.
- **3.3** IF the outcome of creation or closure remains uncertain, THEN Vorela SHALL surface the pending check across restarts and keep new starts blocked until recovery or explicit operator confirmation.
- **3.4** WHEN the operator stops the OBS broadcast, Vorela SHALL stop OBS output and leave the Vidu session under its existing deadline and End session control.

## 4. Live cues

- **4.1** WHILE live with speech enabled and space in the queue, WHEN the operator submits a valid line, a speakable reply, or a library track, Vorela SHALL enqueue it for sequential playback.
- **4.2** WHEN a song finishes normally with gifts buffered for thanks, Vorela SHALL apply the current gift policy after the configured speech gap.
- **4.3** WHEN an operator plays an imported dance on an available stage between songs, the stage SHALL play the clip with its audio track if present, mute avatar audio, pause background music, and return on completion or operator stop.
- **4.4** WHILE presenting a product in a live session, the desk SHALL let the operator switch or remove a handheld reference image and queue narration through the regular speech control.
- **4.5** WHEN the operator interrupts live playback, Vorela SHALL discard pending offers and invalidate wire packets from the interrupted playback.
