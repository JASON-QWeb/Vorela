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
    const remaining = line && !line.hidden ? line.deadline - performance.now() : 0;
    node.textContent = remaining > 0 && visible(line.liveId) ? line.text : "";
    if (node.textContent) timer = setTimeout(render, Math.ceil(remaining));
  }

  function clear() {
    // Keep the last publication across an empty snapshot or temporary loss of visibility.
    if (line) line.hidden = true;
    render();
  }

  function samePublication(liveId, id, text, end, until) {
    if (line?.liveId !== liveId) return false;
    if (id && line.id) return id === line.id;
    // For legacy snapshots, match the original text and expiry.
    if (text !== line.text) return false;
    if (Number.isSafeInteger(end) && Number.isSafeInteger(line.end)) return end === line.end;
    return until === line.until;
  }

  function sync({ live_id: liveId, subtitle: text, subtitle_id: id, subtitle_until: until,
    subtitle_ttl_ms: ttl, subtitle_deadline_ms: end }) {
    if (!liveId || !text || !Number.isSafeInteger(until) || !Number.isSafeInteger(ttl) || ttl <= 0) {
      clear();
      return;
    }
    const serverDeadline = Number.isSafeInteger(end);
    wallOffset = Math.max(wallOffset, Date.now() - performance.now());
    let deadline = serverDeadline ? clockOffset + end : Math.min(performance.now() + ttl, until - wallOffset);
    if (samePublication(liveId, id, text, end, until)) {
      id ??= line.id;
      end ??= line.end;
      if (Number.isFinite(line.deadline)) deadline = Math.min(deadline, line.deadline);
    }
    line = { liveId, text, id, end, until, deadline, hidden: false };
    render();
  }

  return { clear, render, sync, observeClock };
}
