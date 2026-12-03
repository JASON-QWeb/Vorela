# Audience and model runtime design

## Listener ownership (1, 2)

| Input | Lifetime and delivery |
| --- | --- |
| Douyin | `src/main.rs` starts `src/douyin/mod.rs` with the app. It follows the saved room, reacts to target changes, and uses `src/douyin/live.rs` for the built-in connection. Chat, gifts, and arrivals enter the same audience handler. `src/douyin/combos.rs` tracks cumulative gift counts and credits amounts already delivered when a combo resumes. |
| YouTube | `src/session.rs` owns the collector task. In `src/audience.rs`, the poller reads the active chat ID from the YouTube Data API v3 video response, skips the first page, then follows the chat cursor and polling interval. Super Chats, Super Stickers, and membership gifting events with a display message enter as gifts. Tearing down the session stops the collector. |
| Local collector | `POST /api/ingest` in `src/api.rs` has a 16 KiB body limit. `src/server.rs` checks loopback host, origin when present, and the ingest bearer token. The handler passes the source `local` to `src/audience.rs` even when the payload names a platform such as TikTok. |

`Incoming` requires an event ID and author. A chat needs text. A gift can supply a gift name or use its text, and a join can omit text. The receive path validates the event, then checks a bounded history of 2,048 source-and-ID pairs before logging or queuing work. Keep the same ID when retrying a delivery.

## Reply and gift decisions (3)

- For ordinary comments, `src/audience.rs` chooses review, read, or reply. `src/replies.rs` resolves profile rules to a spoken line, a skip, or model generation. Its history selects recent turns for a recognized follow-up with a stable viewer ID. `src/dialogue.rs` streams generated text to the speech pipeline.
- `src/speech/queue.rs` holds 24 regular offers and 12 priority offers. In `src/speech.rs` a waiting regular offer gets a turn after three consecutive priority offers. The worker serializes playback and respects the configured speech gap.
- Gift thanks have a separate setting from ordinary comment mode. During singing, `src/director.rs` groups up to 100 distinct author and gift-name pairs. `src/speech/song.rs` applies the current policy after the song. During a dance, `src/dance/gifts.rs` holds gifts for settlement when the clip ends.

## Service supervision (4)

`src/api.rs` exposes `/api/voice` and `/api/model` for voice and chat. On both routes, GET returns status, POST requests launch, and DELETE requests stop. `src/services.rs` serializes operations per service, checks the loopback listener, and tracks the child process group. A compatible, ready service can answer requests even when its process belongs to someone else. Status reports readiness and ownership separately.

The embedded `runtime/models/start-model.sh` provisions a Python 3.12 environment per service with uv and shares a model cache under the app data directory. `runtime/models/voice-service.py` loads Ming 3.0 0.5B 4-bit for Chinese or ZONOS3-Mini with Willow for English. It serializes synthesis and returns WAV. The chat launcher starts the MLX LM server with Qwen2.5-1.5B-Instruct 4-bit.

`src/services/voice_download.rs` accepts automatic, official, or mirror sources, zero to five retries, and an optional read timeout of 1–300 seconds. `runtime/models/model_fetch.py` reports download progress. With default settings, repeated network failures can switch voice downloads to the mirror at the same model revision. Local disk errors end the download.
