export function stageCaptions(node, visible) {
  let line, timer;

  function render() {
    clearTimeout(timer);
    const remaining = line ? Math.min(line.until - Date.now(), line.deadline - performance.now()) : 0;
    node.textContent = remaining > 0 && visible(line.liveId) ? line.text : "";
    if (node.textContent) timer = setTimeout(render, Math.ceil(remaining));
  }

  function clear() {
    line = null;
    render();
  }

  function sync({ live_id: liveId, subtitle: text, subtitle_until: until, subtitle_ttl_ms: ttl }) {
    if (!liveId || !text || !Number.isSafeInteger(until) || !Number.isSafeInteger(ttl) || ttl <= 0) {
      clear();
      return;
    }
    // Stage and server share the local clock. A buffered event keeps its original
    // expiry, including the first snapshot after reconnecting. Keep the earlier
    // monotonic deadline as well if the wall clock moves back during this line.
    let deadline = performance.now() + Math.min(ttl, until - Date.now());
    if (line?.liveId === liveId && line.until === until) deadline = Math.min(deadline, line.deadline);
    line = { liveId, text, until, deadline };
    render();
  }

  return { clear, render, sync };
}
