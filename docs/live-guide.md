# Live Guide

English · [简体中文](live-guide-cn.md)

## 1. Before You Stream

### Requirements

- **System**: Apple Silicon Mac (built and tested on Apple M4 with local ad-hoc signing).
- **Dependencies**: FFmpeg for audio processing and `uv` for local models:
  ```sh
  brew install ffmpeg uv
  ```
- **Streaming**: [OBS Studio](https://obsproject.com/download) 28 or later.

### Windows & Language

- Double-click `Vorela.app` to open the studio console; **Open stage** opens a second standalone stage window in the same app.
- Closing the console window keeps active stream tasks running—click the Dock icon to bring it back. To quit the app and stop all background services it launched, press `⌘Q` or click **Quit Vorela** in **Settings**. Quit the older console before upgrading when your current tasks can safely stop.
- Use **English / 中文** in the top-right corner to switch the UI language. Choose the avatar's spoken language under **Settings → Voice and stream language** (Chinese or English).

### Start Local Speech & Chat Models

Open **Settings** and click **Start local MLX** and **Start local chat**. The first launch installs a Python environment and downloads the models; step progress and downloaded bytes appear below the status bar. Once both show **Ready**, you can preview speech locally.

| Service | Default Model / Notes |
| --- | --- |
| Local voice (Chinese) | Ming 3.0 0.5B 4-bit (compiled MLX, 5-step inference) |
| Local voice (English) | ZONOS3-Mini (Willow) |
| Local chat | Qwen2.5-1.5B-Instruct 4-bit, or any compatible custom endpoint |

> Local MLX loads one voice model at a time. Voice cloning with a reference clip requires a speech service that supports it plus a transcript of the clip. Links: [MLX Audio](https://github.com/Blaizzy/mlx-audio) · [MLX LM](https://github.com/ml-explore/mlx-lm)

---

## 2. Three Steps to Go Live

### Step 1: Rehearse Locally (No Session Credits Used)

1. In **Studio → Speak**, enter a line and click **Preview locally**.
2. Switch to **AI reply** and try again to hear the full generate-to-speech flow.

Both steps run while Vidu stays idle, so you can tune scripts, voice, and pacing freely.

### Step 2: Set Up OBS & Run a Sound Check

1. In **Settings → OBS scene and streaming**, click **Open OBS** (a download link appears if OBS is not installed).
2. Configure two things in OBS:
   - **Settings → Video**: set canvas and output resolution (`720 × 1280` works well for portrait streams).
   - **Tools → WebSocket Server Settings**: enable the WebSocket server.
3. Back in Vorela, enter the local port and password, click **Create Vorela scene**, and select `Vorela · 数字人` in OBS.
   - Scene creation sets stage audio monitoring to **Monitor and Output**, routing audio to both the OBS broadcast and your Mac speakers (so system-audio capture tools can also pick it up; OBS Virtual Camera carries video only).
   - After a successful connection, the password is saved in `.env` and can be left blank afterward.
4. Enter your platform's stream URL and stream key in the same section and click **Save to OBS**. Leave the key blank to reuse it for the same URL; provide a new key whenever you switch URLs.
5. Verify the stage reports WebRTC and H.264 as available, start a local recording in OBS, click **Stage sound check** in Vorela, and confirm both the OBS mixer meters and playback audio in the recording.

> You can also click **Copy OBS URL** to add a Browser Source manually and check **Control audio via OBS**. The standalone stage window and OBS share one RTC viewer slot—close the standalone stage window before switching to OBS.

### Step 3: Connect Vidu & Go Live

1. In **Settings**, save your Vidu API key and either upload a single-person portrait photo (PNG, JPEG, or WebP, up to 8 MiB) or enter an avatar ID from your account (avatar ID takes precedence if both are set). Choose resolution, motion library, and session time limit (default: 5 minutes), then save.
2. Click **Start session** and confirm the time limit and estimated cost. Once live, send a line and an action to check first-frame latency, likeness stability, and lip-sync, and review an OBS test recording.
3. When ready, click **Go live** under **Settings → OBS scene and streaming**. The status bar tracks duration and dropped frames.
4. To finish, click **End stream**, then return to **Studio** and click **End session** until you see **Vidu confirmed the session ended**.

> **Billing reminder**: Stopping the OBS stream does **not** end the Vidu session. Billing continues until you click **End session** or hit the time limit. Vidu S2 component sessions cost 1 credit/sec (~¥1.875/min, ~1,800 credits per 30 min); final charges follow Vidu's platform billing. On disconnects, Vorela only tries to recover the existing session; if session creation or termination cannot be confirmed, a pending check stays in the console across restarts. [Vidu S2 Parameters & Pricing](https://platform.vidu.cn/vidu-stream/doc/s2-avatar/component/parameters)

---

## 3. Connect Live Chat Platforms

Select your platform first under **Settings → Interaction, auto-broadcast & chat** (required before saving). Only fields and listeners for the chosen platform appear and run. Then choose the chat mode: **Show only**, auto-read, or auto-reply.

### Douyin

- Enter a room ID or paste a `live.douyin.com` URL.
- Vorela fetches an anonymous `ttwid`, checks room status, and connects via signed WebSocket for chat, gifts, and arrivals. Offline rooms are polled every 30 seconds and joined automatically once live; events log even before a Vidu session starts.
- Combo gifts are merged and thanked once the combo finishes or pauses for 3 seconds.
- If anonymous access is restricted, save a logged-in Douyin cookie under credentials.
- **Fallback**: Built-in signing and decoding are ported from [douyinLive](https://github.com/jwwsjlm/douyinLive) (unofficial; platform signature changes or anti-bot checks may interrupt it). If it breaks, set an external `douyinLive` binary path and port (default `1089`) under the advanced section; Vorela manages its process and writes `douyin.log`. Clear the path to return to the built-in listener.

### YouTube

- Uses YouTube Data API v3.
- Save your API key under credentials and enter the active live video ID.

### TikTok / Other Platforms (Local HTTP Ingest)

Push events from any authorized local collector. Click **Copy local chat ingest info** in Settings and POST JSON using the copied URL and token. **This endpoint remains active regardless of the selected platform.**

- Default URL: `POST http://127.0.0.1:19848/api/ingest`
- Header: `Authorization: Bearer <token>`

| Field | Description |
| --- | --- |
| `id` | Deduplication ID; prefer the platform event ID and reuse it on retries |
| `platform` | Optional: `douyin`, `tiktok`, `youtube`, or `local` |
| `kind` | `chat`, `gift`, or `join`; falls back to `gift` boolean if omitted |
| `author` | Viewer display name |
| `viewer_id` | Optional stable viewer ID for multi-turn follow-up matching |
| `text` | Chat message or gift note (optional for `join`, or for `gift` when `gift_name` is set) |
| `gift` | Legacy boolean; `true` treats the event as a gift |
| `gift_name` | Gift name on the platform |
| `gift_count` | Gift quantity (default `1`) |

---

## 4. Show Controls & Content

### Scripts, Rules & Knowledge Base

Edit scripts for the active language in **Settings → Edit scripts**. Files live under `prompts/<profile>/` in the app data directory (`zh.json` / `en.json`). Settings displays the current revision and checks for on-disk changes before saving.

- `events`: Multiple candidate lines per scene (welcomes, gift thank-yous, post-song outros); Vorela avoids repeating recent lines.
- `chat_rules`: Match chat text to preset answers, skip rules, or candidate replies; unmatched comments needing a reply go to the language model.
- `gift_rules`: Match exact gift names and counts to preset thank-yous.
- **Knowledge base**: If `avatars/cn/xiaorou_knowledge_base.txt` exists in the project, the Chinese profile loads it automatically and picks up edits live.

### Welcome & Gift Behavior

- Speech plays sequentially with at least the configured cooldown between utterances.
- Follow-up context (last two turns) is attached only when a viewer can be reliably matched.
- When not singing, the avatar rotates periodic welcomes and occasionally greets arrivals. In Chinese streams, arrival welcomes skip usernames containing Latin letters; when thanking those viewers, the avatar addresses them as "老板" or "朋友".

### Song Library & Requests

- Manually import licensed audio tracks (up to 32 MiB and 10 minutes each).
- With **Song requests** enabled, viewers can queue tracks by sending a request with the full song title; **Scheduled song** rotates through the library on an interval.
- Singing pauses welcomes and idle choreography; gifts arriving mid-song are queued and thanked together once the song finishes and the avatar returns to a natural pose.

### Dance Videos

- Import MP4, MOV, or WebM clips (up to 1 GiB each, stored locally for reuse) under **Audio, reference images and songs → Dance videos**.
- With the stage open, select a clip and click **Play dance**. The video plays at its native aspect ratio with original audio while the avatar and BGM mute, then returns automatically (or immediately on demand).

---

## 5. Recording Inspection

Pass any OBS recording to the inspection script (also bundled at `Contents/Resources/inspect-recording.py`):

```sh
python3 scripts/inspect-recording.py <path-to-recording>
```

It reports decoded frame count, average FPS, maximum frame gap, and audio-vs-video track offsets (positive means audio lags video). Use the timestamps to locate stutters, and watch playback to verify lip-sync.
