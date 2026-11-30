// A playback owns its fetch, audio element callbacks and manual autoplay retry.
export function songPlayer({ audio, fetchBlob, owner, pauseBgm, muteRtc, resumeBgm, blocked, clearBlocked = () => {} }) {
  let songGen = 0, current = null;
  const valid = item => item.gen === songGen && owner() && current === item;
  function dispose() {
    clearBlocked();
    audio.onended = null;
    audio.pause();
    audio.removeAttribute("src");
    audio.load();
    if (current?.url) URL.revokeObjectURL(current.url);
  }
  function stop() {
    songGen++;
    if (!current) return;
    dispose();
    current = null;
    muteRtc(false);
    resumeBgm();
  }
  function seekForward(item) {
    if (item.elapsed - audio.currentTime > 0.75) {
      try { audio.currentTime = item.elapsed; } catch {}
    }
  }
  async function load(item, wav) {
    const path = "/api/stage/track/" + encodeURIComponent(item.trackId) + (wav ? "/wav" : "");
    const blob = await fetchBlob(path, item.controller.signal);
    if (!valid(item)) return;
    if (item.url) URL.revokeObjectURL(item.url);
    item.url = URL.createObjectURL(blob);
    audio.src = item.url;
    audio.volume = item.volume;
    audio.onended = () => {
      if (!valid(item) || wav !== item.wav) return;
      item.finished = true;
      clearBlocked();
      muteRtc(false);
      resumeBgm();
    };
    audio.load();
  }
  async function start(item) {
    seekForward(item);
    muteRtc(true);
    try {
      await audio.play();
      if (valid(item) && !item.finished) { item.playing = true; clearBlocked(); }
    } catch (err) {
      if (!valid(item) || err.name === "AbortError") return;
      if (err.name === "NotAllowedError") {
        item.blocked = true;
        blocked(() => {
          if (!valid(item) || !item.blocked) return;
          item.blocked = false;
          clearBlocked();
          return drive(item);
        });
      } else if (!item.wav) {
        item.wav = true;
        await load(item, true);
        if (valid(item)) await start(item);
      } else {
        throw err;
      }
    }
  }
  function failed(item, err) {
    if (!valid(item) || err.name === "AbortError") return;
    item.finished = true;
    clearBlocked();
    muteRtc(false);
    resumeBgm();
  }
  function drive(item) {
    if (item.finished || item.blocked) return;
    if (!item.url) {
      item.prepared ??= load(item, false).then(() => {
        if (valid(item)) return drive(item);
      }).catch(() => {
        if (valid(item)) item.prepared = null;
      });
      return item.prepared;
    }
    if (!item.wantPlay) return;
    if (item.playing) { seekForward(item); return; }
    // start() reaches audio.play() synchronously, including from the unlock click.
    item.task ??= start(item).catch(err => failed(item, err)).finally(() => {
      if (valid(item)) item.task = null;
    });
    return item.task;
  }
  return {
    active: () => !!current && !current.finished,
    stop() { current?.controller.abort(); stop(); },
    sync(msg) {
      if (!owner() || !msg?.playback_id || !msg.track_id) return;
      if (current?.id !== msg.playback_id) {
        songGen++;
        if (current) { current.controller.abort(); dispose(); muteRtc(false); }
        current = { id: msg.playback_id, gen: songGen, trackId: msg.track_id, controller: new AbortController(),
          volume: 0.95, elapsed: 0, wantPlay: false, wav: false };
        pauseBgm();
      }
      const item = current;
      if (msg.volume != null) audio.volume = item.volume = Math.max(0, Math.min(1, msg.volume));
      item.elapsed = Math.max(item.elapsed, (msg.elapsed_ms || 0) / 1000);
      item.wantPlay ||= msg.state === "play" || msg.event === "song_play";
      return drive(item);
    },
  };
}
