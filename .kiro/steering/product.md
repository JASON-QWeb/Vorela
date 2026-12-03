---
inclusion: always
---

# Vorela Live Studio

Vorela is a desktop studio for a livestream operator on an Apple Silicon Mac running macOS 14 or later. The operator supplies a portrait or an existing avatar ID, directs the host from the desk, and sends the stage to OBS for recording or broadcast.

- **Rehearse on the Mac.** Start local MLX voice and chat in Settings. In Studio, preview a line or a reply and listen through the desk player. Rehearsal can run with Vidu idle. The spoken language and the desk's interface language have separate controls.
- **Check the output in OBS.** With the OBS Studio 28+ WebSocket server enabled, create the Vorela scene and select it in OBS. Run Stage sound check while the cloud session is idle. Watch the mixer, make a local recording in OBS, and listen to the recording. The OBS browser source and the standalone stage share one viewer slot.
- **Start and finish a Vidu session.** The desk asks the operator to confirm the configured time limit and estimated spend. The default limit is five minutes. The Vidu session can continue after the OBS stream stops. End the session in Studio and check for Vidu's confirmation. An uncertain creation or close leaves a recovery entry for the next launch.
- **Work the audience feed.** The Douyin listener can receive chat, gifts, and arrivals before a Vidu session. The YouTube Data API poller joins the configured live video during a Vidu session. Authorized local collectors can post to HTTP ingest with any platform selected. Operators can review messages, read them aloud, or use reply rules and local chat. Gift thanks have their own control.
- **Direct the show.** Queue an imported song from the desk, accept song requests, or enable scheduled singing. Eligible gifts wait for the song outro. Cut to an imported dance clip with its own audio, then return to the stage. For a product showcase, switch the live avatar's handheld reference image and send the product script or answer a viewer through the speech controls.

The operator walkthrough is in `docs/live-guide.md`. The installation requirements and first-stream sequence are in `README.md`.
