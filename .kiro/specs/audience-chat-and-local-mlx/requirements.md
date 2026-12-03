# Audience chat and local MLX requirements

Collectors deliver viewer events to `src/audience.rs`. The desk's local model controls use the service supervisor in `src/services.rs`.

## 1. Platform listeners

- **1.1** WHEN Douyin is selected with a valid room, Vorela SHALL follow that room independently of the Vidu session. IF the room is offline, THEN the listener SHALL check again after 30 seconds while the target stays selected.
- **1.2** WHEN a tracked Douyin gift combo ends or receives no update for three seconds, the listener SHALL deliver the outstanding gift count to the audience feed.
- **1.3** WHEN a Vidu session obtains usable RTC credentials with YouTube selected, a video ID saved, and a YouTube credential configured, Vorela SHALL look up the video's active live chat. On connection the poller SHALL skip the initial backlog, then ingest new pages using the returned cursor.

## 2. Local HTTP ingest

- **2.1** WHILE the studio server is running, its loopback ingest endpoint SHALL accept authorized, valid chat, gift, and join events regardless of the selected platform. IF a request passes the host and origin checks but lacks a valid ingest token, THEN the server SHALL return HTTP 401.
- **2.2** WHEN an event ID repeats for the same input source within the retained history, ingest SHALL return `accepted: false` and skip logging and playback for that delivery.

## 3. From a comment to a reply

- **3.1** WHEN an ordinary comment arrives, Vorela SHALL log it in the audience feed. WHILE live with speech enabled, Vorela SHALL use the selected mode to show it only, queue its text for reading, or apply the reply rules.
- **3.2** WHEN an eligible live gift arrives between performances, Vorela SHALL give its spoken response a priority queue slot if capacity permits. During singing, Vorela SHALL collect eligible gifts in the song buffer and apply the current gift policy at the outro.
- **3.3** WHEN generating a recognized follow-up, Vorela SHALL use at most the last two recent turns matching the same viewer ID and prompt version.

## 4. Local models

- **4.1** WHEN a local model starts on a free service port, Vorela SHALL use the service's uv-managed environment. Voice SHALL load one model for the selected spoken language. Chat SHALL serve Qwen2.5-1.5B-Instruct 4-bit.
- **4.2** WHILE Vorela is starting a managed service, its status endpoint SHALL report startup progress. WHEN voice becomes reachable, readiness SHALL depend on the loaded language matching the selected language.
- **4.3** IF a voice launch specifies an unsupported source, retry count, or read timeout, THEN the API SHALL reject the request before launch.
- **4.4** WHEN the operator stops a managed service, Vorela SHALL reap its process group and clear its startup progress. IF an external listener occupies the port, THEN the stop request SHALL report the conflict and leave that listener running.
