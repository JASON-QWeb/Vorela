// Keep the displayed URL alive while its successor is fetching and decoding.
export function monitorFrames(request, display, timeoutMs = 5000) {
  let frameUrl = "", lastMonitorSeq = 0, wantedSeq = 0, wantedSource = null, pending = null;

  function replace(url, seq) {
    const old = frameUrl;
    frameUrl = url;
    lastMonitorSeq = seq;
    if (url !== old) display(url);
    if (old && old !== url) URL.revokeObjectURL(old);
  }

  function cancel() {
    wantedSeq = 0;
    if (pending) finish(pending);
  }

  function clear() {
    cancel();
    wantedSource = null;
    replace("", 0);
  }

  function sync(v, visible) {
    if (!v.monitor_source || !(v.monitor_seq > 0) || (v.phase !== "live" && !v.dance?.started)) return clear();
    if (wantedSource !== v.monitor_source) {
      clear();
      wantedSource = v.monitor_source;
    }
    wantedSeq = visible ? v.monitor_seq : 0;
    if (!pending && wantedSeq > lastMonitorSeq) return load(wantedSeq);
  }

  function finish(next, url, seq) {
    if (pending !== next) return;
    pending = null;
    clearTimeout(next.timer);
    if (url === undefined) next.controller.abort();
    if (next.image) {
      next.image.onload = next.image.onerror = null;
      if (url !== next.url) next.image.removeAttribute("src");
    }
    if (url !== undefined) replace(url, seq);
    if (next.url && next.url !== url) URL.revokeObjectURL(next.url);
    // Coalesce all status updates received during download or image decoding.
    if (wantedSeq > Math.max(next.seq, lastMonitorSeq)) void load(wantedSeq);
  }

  function load(seq) {
    const next = pending = { seq, source: wantedSource, controller: new AbortController() };
    next.timer = setTimeout(() => finish(next), timeoutMs);
    const stopped = new Promise(resolve => next.controller.signal.addEventListener("abort", resolve, { once: true }));
    return Promise.race([download(next), stopped]);
  }

  async function download(next) {
    try {
      const response = await request("/api/monitor", { signal: next.controller.signal });
      if (pending !== next) return;
      if (response.status === 204) return finish(next, "", 0);
      const source = response.headers?.get("x-monitor-source");
      if (source !== next.source) return finish(next);
      const blob = await response.blob();
      if (pending !== next) return;
      const image = next.image = new Image();
      next.url = URL.createObjectURL(blob);
      const received = Number(response.headers?.get("x-monitor-seq")) || next.seq;
      image.onload = () => {
        if (source === wantedSource) finish(next, next.url, received);
      };
      image.onerror = () => finish(next);
      image.src = next.url;
    } catch {
      finish(next);
    }
  }

  return { sync, cancel, clear };
}
