// Audio-only and full settings writes share a queue. Unacknowledged fields survive a failed write.
export function liveAudioSaver({ write, syncForm, unsaved, delay = ms => new Promise(r => setTimeout(r, ms)) }) {
  let pending = {}, inFlight = {}, tail = Promise.resolve(), timer, revision = 0;
  const latest = new Map();
  function serialize(fn) {
    const result = tail.then(fn);
    tail = result.catch(() => {});
    return result;
  }
  function take() {
    inFlight = pending;
    pending = {};
    return inFlight;
  }
  function failed(error) {
    pending = { ...inFlight, ...pending };
    inFlight = {};
    unsaved(error);
  }
  async function flush() {
    for (let attempt = 0; Object.keys(pending).length; attempt++) {
      try {
        await write(take());
        inFlight = {};
        unsaved(null);
        return;
      } catch (e) {
        pending = { ...inFlight, ...pending };
        inFlight = {};
        if (attempt === 2 || (e.status && e.status < 500 && ![408, 429].includes(e.status))) {
          unsaved(e);
          return;
        }
        await delay(250 * 2 ** attempt);
      }
    }
  }
  function since(version) {
    const changes = {};
    for (const [key, edit] of latest) {
      if (edit.revision > version) changes[key] = edit.value;
    }
    return changes;
  }
  return {
    push(patch) {
      revision++;
      for (const [k, value] of Object.entries(patch)) latest.set(k, { value, revision });
      Object.assign(pending, patch);
      syncForm(patch);
      clearTimeout(timer);
      timer = setTimeout(() => serialize(flush), 180);
    },
    flush() { clearTimeout(timer); return serialize(flush); },
    // Keep a GET response from reverting edits already in flight or made while it was loading.
    overlay() {
      const version = revision, dirty = { ...inFlight, ...pending };
      return () => ({ ...dirty, ...since(version) });
    },
    saveSettings(settings, save) {
      const version = revision;
      clearTimeout(timer);
      return serialize(async () => {
        take();
        try {
          // Form fields already reflect every live edit up to the click.
          await save({ ...settings, ...since(version) });
          inFlight = {};
          unsaved(null);
        } catch (e) {
          if (Object.keys(inFlight).length) {
            failed(e);
            clearTimeout(timer);
            timer = setTimeout(() => serialize(flush), 180);
          }
          throw e;
        }
      });
    },
  };
}
