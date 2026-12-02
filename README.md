<div align="center">

<img src="web/mark.png" width="96" height="96" alt="Vorela icon" />

# Vorela

**Turn a single photo into an AI live host — singing, chatting, showcasing products, and replying to live chat in real time.**

English · [简体中文](README_CN.md)

[Live Guide](docs/live-guide.md) · [Development & Packaging](docs/development.md) · [Credits & Notices](NOTICE.md)

</div>

<p align="center">
  <img src="assets/demo/studio-live-desk.gif" width="800" alt="Vorela English live console on macOS showing the real-time avatar monitor, YouTube chat queue, and song request controls" />
</p>

<p align="center"><sub>Vorela Live Studio — monitor your avatar, trigger AI replies, and queue song requests from one desk (English &amp; Chinese UI).</sub></p>

## Live Showcase

Ready for YouTube, TikTok, Douyin, and more — from landscape acoustic sets to portrait gaming, product showcases, and casual hangouts.

<p align="center">
  <img src="assets/demo/youtube-acoustic.gif" width="640" alt="16:9 YouTube Live stream of an AI avatar playing acoustic guitar and singing with live chat on the right" />
</p>
<p align="center">
  <img src="assets/demo/tiktok-gaming.gif" width="250" alt="9:16 TikTok Live gaming stream with the AI avatar reacting to viewer comments" />
  &nbsp;&nbsp;
  <img src="assets/demo/douyin-heart-wink.gif" width="250" alt="9:16 Douyin Live stream with the AI avatar making a heart gesture and winking at the camera" />
</p>

## What It Does

**No 3D rigging.** Upload a single portrait photo (or use an avatar ID) to drive real-time lip-sync and expressions via Vidu. Dialogue and speech synthesis run locally on Apple Silicon Macs (MLX), and OBS handles recording and broadcasting.

- **Real-time live chat** — Built-in Douyin listener, YouTube Data API v3 integration, and a local HTTP ingest endpoint for TikTok or custom tools. Monitor chat only, or turn on auto-read, AI replies, and gift thank-yous.
- **Singing, dancing &amp; product showcases** — Let viewers request songs or run scheduled sets (gifts arriving mid-song are queued and thanked once the song finishes), cut to imported dance clips, or pair custom scripts with live handheld reference images to showcase products and answer questions.
- **Rehearse locally before going live** — Dialogue and voice run on your Mac, so you can preview lines and AI replies while Vidu stays idle, then record a quick OBS test clip to check audio and lip-sync before spending credits.

## Install

Requires an Apple Silicon Mac running **macOS 14 or later**.

### Install with Your Agent

Copy this prompt into an AI assistant that can run commands on your Mac:

```text
Install Vorela on this Mac and verify that the app opens. Follow the installation guide:
https://raw.githubusercontent.com/JASON-QWeb/Vorela/main/docs/ai-install.md
```

### Install manually

1. Download the latest DMG from [GitHub Releases](https://github.com/JASON-QWeb/Vorela/releases/latest), open it, and drag **Vorela** into Applications.
   > If macOS blocks the first launch, allow it under **System Settings → Privacy & Security**.
2. Install FFmpeg (for audio processing) and `uv` (for local MLX models):

```sh
brew install ffmpeg uv
```

## Run from Source

On an Apple Silicon Mac with Xcode Command Line Tools, stable Rust, and Python 3 installed:

```sh
brew install ffmpeg uv
cargo run --locked
```

To build a clickable app bundle, run `./scripts/build-macos.sh` from the repository root and open `dist/Vorela.app`. See [docs/development.md](docs/development.md) for packaging, DMG builds, and headless server mode.

## First Stream

1. **Rehearse locally** — Open **Settings**, click **Start local MLX** and **Start local chat**. Once both models are ready, type a line in **Studio** and click **Preview locally**.
2. **Set up OBS** — Open OBS Studio 28 or later and enable the WebSocket server. In Vorela **Settings**, click **Create Vorela scene**, then run **Stage sound check** and check an OBS recording to verify audio and video.
3. **Connect Vidu & go live** — Save your Vidu API key and a portrait photo (or avatar ID), click **Start session**, and confirm the time limit and estimated cost. When ready to broadcast, enter your platform's stream URL and key in OBS settings and click **Go live**.

> **Remember to end the Vidu session when you finish streaming.** Stopping the OBS broadcast does not end the Vidu session; billing continues until you click **End session** or reach the session time limit (default: 5 minutes). Final charges follow Vidu's platform billing. See [docs/live-guide.md](docs/live-guide.md#2-three-steps-to-go-live) for details.

## License

Vorela is released under the [MIT License](LICENSE). See [NOTICE.md](NOTICE.md) for third-party attributions, Douyin protocol notices, and model/SDK terms.
