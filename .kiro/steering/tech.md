---
inclusion: always
---

# Runtime and build

| Component | Implementation |
| --- | --- |
| Desktop and HTTP | A Rust 2024 binary runs Tokio and Axum. `src/main.rs` binds the desk, stage, and ingest API to loopback, by default on port 19848. `src/desktop.rs` opens the native window. `build.rs` compiles the Objective-C AppKit and WebKit bridges in `native/desktop/` on macOS. |
| Web UI | HTML, CSS, and JavaScript ES modules live in `web/`. `src/server.rs` composes the desk and Settings markup and embeds the assets in the binary. Rebuild after a web edit. The same server serves the standalone stage at `/stage`. |
| Models and audio | `src/services.rs` runs the embedded `runtime/models/start-model.sh` launcher. It uses uv to provision Python 3.12 environments. The voice service uses FastAPI and MLX Audio on port 19849. The MLX LM chat server uses port 19847. Both listen on loopback. `src/audio.rs` uses FFmpeg to decode audio for speech and stage playback. |
| Vidu and OBS | `src/vidu.rs` creates and queries Vidu S2 avatar sessions over HTTP. `src/wire.rs` sends PCM audio and control signals over WebSocket. `web/stage.js` receives avatar media through Tencent RTC. `src/obs.rs` controls the local OBS WebSocket server for scene setup, audio monitoring, and streaming. |
| Packaging | `scripts/build-macos.sh` builds the locked release binary, assembles the app from `packaging/`, and signs it. `scripts/build-dmg.sh` packages the app and verifies the disk image. `docs/development.md` covers source builds and packaging. |

## Verification

Run `cargo check --locked` and `cargo test --locked` for Rust changes. Run `node --test tests/*.test.mjs` for the desk and stage suites.

`.github/workflows/macos.yml` checks Rust formatting, web behavior, model downloads, and UI translations on Linux. Its macOS job runs the locked Rust tests with FFmpeg available. Manual dispatches and version tags also build the DMG. A matching release tag publishes the verified image.
