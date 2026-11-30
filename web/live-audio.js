const routes = new Map([
  ...["song_audio_mode", "song_sync_offset_ms", "song_volume", "bgm_volume", "bgm_duck_percent"]
    .map(key => [key, "/api/audio-live"]),
  ...["audience_mode", "auto_welcome", "welcome_joins", "auto_thank_gifts", "auto_sing", "song_requests"]
    .map(key => [key, "/api/live-controls"]),
]);

const retryable = error => !error.status || error.status >= 500 || [408, 429].includes(error.status);

async function writeRoute(edits, path, write, delay) {
  for (let attempt = 0; ; attempt++) {
    for (const [key, value] of Object.entries(edits.pending)) {
      if (routes.get(key) !== path) continue;
      edits.inFlight[key] = value;
      delete edits.pending[key];
    }
    try {
      await write(edits.inFlight, path);
      for (const key of Object.keys(edits.inFlight)) edits.failed.delete(key);
      edits.inFlight = {};
      return;
    } catch (error) {
      if (!retryable(error) || attempt === 2) {
        for (const [key, value] of Object.entries(edits.inFlight)) edits.failed.set(key, { value, error });
        edits.inFlight = {};
        return;
      }
      edits.pending = { ...edits.inFlight, ...edits.pending };
      edits.inFlight = {};
      await delay(250 * 2 ** attempt);
    }
  }
}

async function flushRoutes(edits, write, delay, unsaved, explicit) {
  const keys = Object.keys(edits.pending);
  const editedRoutes = new Set(keys.map(key => routes.get(key)));
  const corrected = new Set(keys.filter(key => edits.failed.has(key)).map(key => routes.get(key)));
  for (const [key, { value, error }] of edits.failed) {
    // A validation failure needs a correction to its group. Transient failures can be retried on the next edit.
    if (corrected.has(routes.get(key)) || (retryable(error) && (explicit || editedRoutes.has(routes.get(key))))) {
      edits.pending[key] ??= value;
    }
  }
  const paths = new Set(Object.keys(edits.pending).map(key => routes.get(key)));
  for (const path of paths) await writeRoute(edits, path, write, delay);
  const error = edits.failed.values().next().value?.error ?? null;
  if (paths.size) unsaved(error);
  return error;
}

// Both live endpoints and the settings form share the same ordering and GET overlays.
export function liveAudioSaver({ write, syncForm, unsaved, delay = ms => new Promise(r => setTimeout(r, ms)) }) {
  const edits = { pending: {}, inFlight: {}, failed: new Map() }, latest = new Map();
  let tail = Promise.resolve(), timer, revision = 0;
  function serialize(fn) {
    const result = tail.then(fn);
    tail = result.catch(() => {});
    return result;
  }
  function schedule() {
    clearTimeout(timer);
    timer = setTimeout(() => serialize(() => flush()), 180);
  }
  function dirtyFields() {
    const rejected = {};
    for (const [key, edit] of edits.failed) rejected[key] = edit.value;
    return { ...rejected, ...edits.inFlight, ...edits.pending };
  }
  function since(version) {
    const changes = {};
    for (const [key, edit] of latest) {
      if (edit.revision > version) changes[key] = edit.value;
    }
    return changes;
  }
  const flush = (explicit = false) => flushRoutes(edits, write, delay, unsaved, explicit);
  return {
    supports: key => routes.has(key),
    hasPending: () => Object.keys(dirtyFields()).length > 0,
    push(patch) {
      revision++;
      for (const [key, value] of Object.entries(patch)) latest.set(key, { value, revision });
      Object.assign(edits.pending, patch);
      syncForm(patch);
      schedule();
    },
    flush() { clearTimeout(timer); return serialize(() => flush(true)); },
    overlay() {
      const version = revision, dirty = dirtyFields();
      return () => ({ ...dirty, ...since(version) });
    },
    saveSettings(fields, save) {
      const version = revision;
      clearTimeout(timer);
      return serialize(async () => {
        if (!Object.keys(fields).length) {
          const error = await flush(true);
          if (error) throw error;
          return;
        }
        const queued = edits.pending;
        edits.inFlight = dirtyFields();
        edits.pending = {};
        try {
          const patch = { ...edits.inFlight };
          for (const [key, value] of Object.entries(fields)) {
            // A newer live edit may already have been acknowledged while the form waited.
            if ((latest.get(key)?.revision ?? 0) <= version) patch[key] = value;
          }
          if (Object.keys(patch).length) await save(patch);
          edits.failed.clear();
          unsaved(null);
        } catch (error) {
          if (Object.keys(edits.inFlight).length) unsaved(error);
          edits.pending = { ...queued, ...edits.pending };
          if (Object.keys(edits.pending).length) schedule();
          throw error;
        } finally {
          edits.inFlight = {};
        }
      });
    },
  };
}
