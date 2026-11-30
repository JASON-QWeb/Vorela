export function stageCaptions(node, visible) {
  let line, timer, clockOffset = -Infinity;
  let wallOffset = Date.now() - performance.now();

  function observeClock(serverTime, sentAt) {
    if (Number.isSafeInteger(serverTime)) {
      // The snapshot was taken after the request left. This gives a conservative
      // mapping from server uptime to performance.now(), also valid for buffered SSE.
      clockOffset = Math.max(clockOffset, sentAt - serverTime);
    }
  }

  function render() {
    clearTimeout(timer);
    const remaining = line ? line.deadline - performance.now() : 0;
    node.textContent = remaining > 0 && visible(line.liveId) ? line.text : "";
    if (node.textContent) timer = setTimeout(render, Math.ceil(remaining));
  }

  function clear() {
    // Keep the deadline across an empty snapshot or temporary loss of visibility.
    if (line) line.text = "";
    render();
  }

  function sync({ live_id: liveId, subtitle: text, subtitle_until: until, subtitle_ttl_ms: ttl, subtitle_deadline_ms: end }) {
    if (!liveId || !text || !Number.isSafeInteger(until) || !Number.isSafeInteger(ttl) || ttl <= 0) {
      clear();
      return;
    }
    const serverDeadline = Number.isSafeInteger(end);
    wallOffset = Math.max(wallOffset, Date.now() - performance.now());
    let deadline = serverDeadline ? clockOffset + end : Math.min(performance.now() + ttl, until - wallOffset);
    const id = serverDeadline ? end : until;
    if (line?.liveId === liveId && line.id === id && Number.isFinite(line.deadline)) {
      deadline = Math.min(deadline, line.deadline);
    }
    line = { liveId, text, id, deadline };
    render();
  }

  return { clear, render, sync, observeClock };
}
