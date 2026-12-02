# Development & Packaging

English · [简体中文](development-cn.md)

## 1. Local Development & Running

Requires Xcode Command Line Tools, stable Rust, and Python 3. Install `brew install ffmpeg uv` for audio processing and local model tests.

```sh
# Desktop app window mode (same native windows as the packaged app)
cargo run --locked

# Headless server mode
cargo run --locked -- --no-open
```

The console, OBS stage, and ingest API share a single localhost-only port. Model weights, imported audio, and uploaded portraits stay local.

### Environment Variables

| Variable | Default | Purpose |
| --- | --- | --- |
| `VORELA_PORT` | `19848` | Localhost port for console, stage, and ingest API |
| `VORELA_DATA_DIR` | `~/Library/Application Support/Vorela` | App data directory; when set explicitly, song title maps also load from `<VORELA_DATA_DIR>/avatars/` |
| `VORELA_SIGN_IDENTITY` | Ad-hoc local signing | Code-signing identity for `build-macos.sh` |
| `HF_ENDPOINT` | Official Hugging Face Hub | Custom hub/mirror URL honored first by voice download `auto` mode |

---

## 2. Codebase Map

| Area | Files to Read |
| --- | --- |
| Startup, quit, native windows | `src/main.rs` starts the local Axum server; `src/desktop.rs` drives AppKit windows in `native/desktop/`. |
| Console, settings, stage | `web/index.html` and `web/settings.html` form the console; `web/stage.html` is the standalone stage. `src/server.rs` embeds web assets into the binary (rebuild after edits). |
| Chat, song requests, gift thank-yous | `src/douyin/` and the YouTube poller feed `src/audience.rs`, which queues speech in `src/speech.rs`; singing lives in `src/speech/song.rs`. |
| Vidu sessions & OBS streaming | `src/session.rs` manages session lifecycle; `src/vidu.rs` and `src/wire.rs` talk to Vidu. `src/obs.rs` controls OBS; `web/stage.js` receives RTC video. |
| HTTP API & config | `src/api.rs` registers routes; `src/server.rs` checks access. `src/config.rs` validates and persists settings; `src/paths.rs` resolves data paths. |
| Scripts & local models | `prompts/defaults/` holds default CN/EN scripts; `runtime/models/` scripts are embedded by `src/services.rs` and unpacked into the data directory on model start. |
| Packaging | `scripts/build-macos.sh` builds and signs the bundle; icon and `Info.plist` live in `packaging/`. |

---

## 3. Tests & Pre-Commit Checks

```sh
cargo fmt --all -- --check
cargo test --locked
python3 scripts/check-i18n.py
```

- **Rust unit tests**: Colocated with modules. The Douyin connector also checks against 4,006 recorded upstream Go outputs; see [scripts/douyin/README.md](https://github.com/JASON-QWeb/Live3D/blob/main/scripts/douyin/README.md) to refresh them.
- **Browser E2E tests**: Run `uv run tests/browser/studio_controls.py` to test library playback, credential saving, and input limits in local Chrome against a temporary data directory (requires FFmpeg).

---

## 4. API Conventions & Runtime Notes

### Cross-Window Settings & Subtitle Concurrency

- **Full settings replacement**: Fetch `GET /api/config`, edit `settings`, and `PUT /api/config` with `revision`. On HTTP `409`, re-fetch the latest snapshot, re-apply your edits, and retry. Use `PATCH /api/config` for partial updates; legacy unversioned `PUT` still performs an explicit replacement.
- **Live subtitle toggles**: `POST /api/live-controls` accepts `subtitles`, `subtitle_revision` (from config snapshots, status polling, or write responses), and a per-click UUID `edit_id` (reused on retries). A `409` returns the current value and revision so the UI can sync before retrying; re-read revisions after a server restart.

### Voice Model Downloads & Mirror Failover

`POST /api/voice` accepts an empty body or a launch-scoped JSON payload, for example:

```json
{"source": "auto", "max_retries": 2, "read_timeout": 30}
```

- `source`: `auto` (default: tries official Hugging Face Hub or `HF_ENDPOINT`, retries once on network error, then falls back to the same revision on HF-Mirror; honors `Retry-After` on rate limits), `official`, or `mirror`.
- `max_retries`: `0–5` (default `2`; `0` disables retries and mirror failover).
- `read_timeout`: `1–300` seconds (omitting uses the download library default). Stopping local MLX cancels active downloads and retry waits.

### Session Logs & Latency Metrics

- After Vidu confirms session end, `sessions.jsonl` records first-frame time, total PCM bytes sent, and Vidu settlement fields.
- "Time to first audio" in the console measures queuing to the first PCM chunk entering the send queue; measure end-to-end viewer latency from stream recordings.

---

## 5. Packaging & Releases

### Build App, ZIP, and DMG

```sh
cargo test --locked
./scripts/build-macos.sh          # Build and sign dist/Vorela.app
open "dist/Vorela.app"

./scripts/build-macos.sh --zip    # Build distributable dist/Vorela.zip (optional trailing output dir)
./scripts/build-dmg.sh            # Build DMG for current architecture
```

### Data Directory & Asset Bundling Rules

- `target/`, `dist/`, `.env`, `avatars/`, `design/`, and `output/` are gitignored.
- The build script bundles listed optional character text files (knowledge bases and song title maps) when present; builds still succeed without them.
- **Runtime behavior**: Running `dist/Vorela.app` inside the repository uses the repository's character files and `.env` by default. When moved outside the repository, first launch copies missing character text files into `<data_dir>/avatars/` and reads `.env` from the app data directory.

### GitHub Actions Releases

- Pushes to `main` and pull requests run tests and build Apple Silicon DMGs.
- To publish a release, bump the version in `Cargo.toml` and `Cargo.lock` and push a matching `vX.Y.Z` tag; once the tag build passes, the workflow attaches the DMG to the GitHub Release.

---

## 6. Measured Benchmarks

- **Local RTMP soak test** (Apple M4 / macOS 26.6.2 / OBS 32.0.4): Verified local Chinese Q&A, TTS, console playback, OBS scene creation/recording, and WebRTC H.264 decoding. A separate OBS profile streamed continuously to a local RTMP sink for `1,805.333` s (`54,160` decoded frames at `720 × 1280`, `30 fps` average) with all 7 Chinese sound-check clips intact.
- **Private Vidu S2 run** (~5 min using public-domain [portrait](https://www.metmuseum.org/art/collection/search/267426) and [prop](https://www.metmuseum.org/art/collection/search/49831) photos): First frame in `33.6` s, `5m 03s` recorded in OBS, `264` billed seconds confirmed by Vidu. Interrupting a long line delivered new audio in `~2.25` s; reloading the OBS stage restored video in `~1.21` s; faint prop/hand ghosting lingered `~20` s after removal confirmation; local chat ingest triggered automated replies.
- **Remaining sign-off**: Production character + live platform chat verification and a 30-minute public broadcast.
