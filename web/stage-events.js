export async function readStageEvents(token, signal, onEvent) {
  while (!signal.aborted) {
    try {
      const r = await fetch("/api/stage/events", {
        headers: { Authorization: "Bearer " + token },
        signal,
        cache: "no-store",
      });
      if (!r.ok || !r.body) throw Error("sse failed");
      const reader = r.body.getReader();
      const decoder = new TextDecoder();
      let buf = "";
      while (!signal.aborted) {
        const { value, done } = await reader.read();
        if (done) break;
        buf += decoder.decode(value, { stream: true });
        let idx;
        while ((idx = buf.indexOf("\n\n")) !== -1) {
          const block = buf.slice(0, idx);
          buf = buf.slice(idx + 2);
          for (const line of block.split("\n")) {
            if (line.startsWith("data:")) {
              try {
                onEvent(JSON.parse(line.slice(5).trim()));
              } catch {}
            }
          }
        }
      }
    } catch {
      if (signal.aborted) break;
    }
    await new Promise((res) => setTimeout(res, 1500));
  }
}

export function dispatchSnapshot(v, handle) {
  handle({ ...v, event: "dance_state" });
  handle({ ...v, ...v.song, event: v.song ? "song_" + v.song.state : "song_stop" });
  handle({ ...v, event: "bgm_state" });
  handle({ ...v, event: "subtitle_state" });
}

// A delta advances its own part independently of other Stage media.
export function mediaClock() {
  const versions = new Map();
  return (part, msg) => {
    const version = msg.media_version;
    if (!Number.isSafeInteger(version) || version < (versions.get(part) ?? -1)) return false;
    versions.set(part, version);
    return true;
  };
}
