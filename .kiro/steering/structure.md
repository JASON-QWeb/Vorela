---
inclusion: always
---

# Repository map

| Change | Start here |
| --- | --- |
| Application lifetime, access, settings | `src/main.rs` starts and shuts down workers. `src/server.rs` checks the host, origin, and bearer token. `src/api.rs` registers the desk and stage routes. `src/config.rs` validates settings and `src/paths.rs` locates local resources. |
| Live session and output | `src/session.rs` owns the run, deadline, and recovery journal. `src/vidu.rs` and `src/wire.rs` handle the cloud session. `src/output.rs` arbitrates the stage viewer and `src/obs.rs` configures OBS. |
| Audience and performances | `src/douyin/` follows rooms. `src/audience.rs` polls YouTube and routes incoming events. `src/speech/` contains the offer queue and song playback. `src/director.rs` schedules songs and welcomes. `src/dance.rs` manages stage clips. |
| Desk, settings, and stage | `web/index.html`, `web/settings.html`, and `web/stage.html` supply the markup. `web/studio.js`, `web/settings.js`, and `web/stage.js` connect the controls to the server. `web/styles/` contains the desk stylesheets. |
| Models and scripts for the host | `runtime/models/` contains the service launcher, download code, and voice server. `prompts/defaults/zh.json` and `prompts/defaults/en.json` supply the built-in language profiles. `src/prompt_store.rs` checks revisions when saving profile edits. |
| Native integration and distribution | `native/desktop/Window.m` hosts the web views and `native/desktop/FilePicker.m` opens the native file chooser. `scripts/` contains build and verification tools. `docs/` contains the live and development guides in English and Chinese. |
| Tests | Rust unit tests live beside their modules. `tests/local_file_shutdown.rs` exercises the headless binary. `tests/` also contains Node desk and stage suites, Python model tests, and Chrome controls coverage in `tests/browser/studio_controls.py`. |

## Repository conventions

- Chinese is the source for UI copy. Update `web/i18n-en.json` when changing visible strings in HTML, JavaScript, or Rust. Run `python3 scripts/check-i18n.py` from the repository root. It checks UI strings against the English dictionary. The spoken scripts in `prompts/defaults/` have their own profiles and rules.
- Keep `Cargo.lock` in sync with `Cargo.toml`. Use locked builds and tests. For dependency or notice edits, `python3 scripts/notices.py /dev/null` exercises license collection for the locked host dependencies. Packaging writes the collected texts into the bundle and also copies `NOTICE.md` and `NOTICE_CN.md`.
- Settings saves the Vidu and YouTube credentials and the OBS WebSocket password in the local `.env` file excluded by `.gitignore`. The stream key is saved in OBS. Keep credential values and access tokens out of version control.
