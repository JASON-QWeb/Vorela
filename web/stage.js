import { t } from "./i18n.js";
import { songPlayer } from "./stage-song.js";
import { dispatchSnapshot, mediaClock, readStageEvents } from "./stage-events.js";
import { dancePlayer } from "./stage-dance.js";
import { frameUploader } from "./stage-frame.js";
import { stageCaptions } from "./stage-captions.js";
sessionStorage.removeItem("vorela.admin");
const supplied = location.hash.slice(1);
if (supplied) {
  sessionStorage.setItem("vorela.stage", supplied);
  history.replaceState(null, "", location.pathname);
}
let token = sessionStorage.getItem("vorela.stage") || "";
const client = crypto.randomUUID();
const picture = document.getElementById("picture"),
  caption = document.getElementById("sub"),
  resume = document.getElementById("resume"),
  stageNotice = document.getElementById("stageNotice"),
  occupiedNotice = document.getElementById("occupiedNotice"),
  takeoverBtn = document.getElementById("takeoverStage"),
  songAudioEl = document.getElementById("songAudio"),
  bgmAudioEl = document.getElementById("bgmAudio");
let rtc = null,
  desired = "",
  joining = false,
  generation = 0,
  status = "standby",
  sdkTask,
  retryAt = 0;
let lastFrameAt = 0,
  lastFrames = 0,
  lastTime = 0,
  frameRate = null,
  width = null,
  height = null,
  stageOwner = false,
  pollPage = null;
const resumes = new Map();
const captions = stageCaptions(caption, id => stageOwner && rtc && !joining && desired === id && !dance.active());
function updateResume() {
  resume.hidden = !resumes.size;
  if (!resumes.size && status === "audio_blocked") status = rtc ? "waiting" : "standby";
}
function clearResume(source) {
  for (const [fn, group] of resumes) if (group === source) resumes.delete(fn);
  updateResume();
}
function holdResume(source, fn) {
  if (source !== "rtc") clearResume(source);
  resumes.set(fn, source);
  updateResume();
}
function loadSdk() {
  if (window.TRTC) return Promise.resolve(window.TRTC);
  if (!sdkTask)
    sdkTask = new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = "/sdk/trtc.js";
      script.integrity = "sha384-ly1Gkjo/1LyiaAdx8mfZ4N/BpBIgFNVQK4FvKp25yli3N1IZPzfrEXSU/7ijlVfr";
      script.onload = () => (window.TRTC ? resolve(window.TRTC) : reject(Error("SDK unavailable")));
      script.onerror = () => {
        script.remove();
        reject(Error("SDK load failed"));
      };
      document.head.append(script);
    }).catch((e) => {
      sdkTask = null;
      throw e;
    });
  return sdkTask;
}
function clearScreen() {
  captions.render();
  picture.replaceChildren();
  lastFrameAt = 0;
  lastFrames = 0;
  lastTime = 0;
  frameRate = width = height = null;
  clearResume("rtc");
}
async function leave() {
  generation++;
  const old = rtc;
  rtc = null;
  desired = "";
  joining = false;
  clearScreen();
  status = "standby";
  if (old) {
    try {
      await old.exitRoom();
    } catch {}
    try {
      old.destroy();
    } catch {}
  }
}
function room(id) {
  const n = Number(id);
  if (String(n) === String(id) && Number.isInteger(n) && n > 0 && n < 4294967295) return { roomId: n };
  return { strRoomId: String(id) };
}
async function join(id, cred) {
  if (joining || Date.now() < retryAt) return;
  joining = true;
  desired = id;
  const version = ++generation;
  status = "joining";
  let instance;
  try {
    const T = await loadSdk();
    if (version !== generation) return;
    instance = T.create();
    rtc = instance;
    instance.on(T.EVENT.REMOTE_VIDEO_AVAILABLE, async ({ userId, streamType }) => {
      if (version !== generation) return;
      try {
        await instance.startRemoteVideo({ userId, streamType, view: picture });
      } catch {
        if (version === generation) status = "rtc_error";
      }
    });
    instance.on(T.EVENT.REMOTE_VIDEO_UNAVAILABLE, () => {
      if (version === generation) {
        status = "lost";
        lastFrameAt = 0;
      }
    });
    instance.on(T.EVENT.AUTOPLAY_FAILED, (e) => {
      if (version === generation) {
        holdResume("rtc", e.resume);
      }
    });
    instance.on(T.EVENT.REMOTE_AUDIO_AVAILABLE, () => {
      if (version === generation && (trtcAudioMuted || danceAudio)) {
        applyTrtcAudioMute(trtcAudioMuted);
      }
    });
    instance.on(T.EVENT.ERROR, () => {
      if (version === generation) status = "rtc_error";
    });
    instance.on(T.EVENT.KICKED_OUT, () => {
      if (version === generation) {
        leave();
        retryAt = Date.now() + 10000;
      }
    });
    await instance.enterRoom({
      sdkAppId: Number(cred.app_id),
      userId: String(cred.user_id),
      userSig: cred.token,
      ...room(cred.channel_id),
      scene: T.TYPE.SCENE_LIVE,
      role: T.TYPE.ROLE_AUDIENCE,
      autoReceiveAudio: true,
      autoReceiveVideo: true,
      enableAutoPlayDialog: false,
    });
    if (version === generation && (trtcAudioMuted || danceAudio)) {
      applyTrtcAudioMute(trtcAudioMuted);
    }
    if (version === generation && status === "joining") status = "waiting";
  } catch {
    if (version === generation) {
      const reason = window.TRTC ? "rtc_error" : "sdk_error";
      await leave();
      if (generation !== version + 1 || !stageOwner) return;
      status = reason;
      retryAt = Date.now() + 5000;
    }
  } finally {
    if (version === generation) {
      joining = false;
      captions.render();
    }
  }
}
resume.onclick = async () => {
  if (!stageOwner) return;
  // Invoke each callback within this click. An in-flight retry can replace its
  // own slot, or its source can stop while another source is still blocked.
  await Promise.all([...resumes.keys()].map(async fn => {
    try { await fn(); resumes.delete(fn); } catch {}
  }));
  updateResume();
};
const frames = frameUploader((id, body, signal, claimId) => fetch("/api/frame/" + client + "/" + encodeURIComponent(id), {
  method: "PUT", headers: { Authorization: "Bearer " + token, "x-stage-claim-id": claimId }, body, signal,
}));
function frame(video, id = desired) {
  return frames.capture(video, id, stageOwner && stageClaim?.id);
}
function observe() {
  const overlay = dance.visible();
  if (overlay) frame(overlay.video, overlay.id).catch(() => {});
  const video = picture.querySelector("video");
  if (!video || video.readyState < 2 || !video.videoWidth || video.paused || !rtc) return;
  const t = performance.now(),
    count = video.getVideoPlaybackQuality?.().totalVideoFrames;
  const advanced = count == null ? video.currentTime !== lastTime : count > lastFrames;
  if (advanced) {
    frameRate = count != null && lastFrameAt > 0 ? ((count - lastFrames) * 1000) / (t - lastFrameAt) : null;
    width = video.videoWidth;
    height = video.videoHeight;
    lastFrameAt = t;
    lastTime = video.currentTime;
    lastFrames = count || 0;
    if (!resumes.size) status = "playing";
    if (!overlay) frame(video).catch(() => {});
  } else if (lastFrameAt && t - lastFrameAt > 5000) {
    status = "lost";
    frameRate = 0;
  }
}
let checkId = "",
  checkUrl = "",
  checkPlayer = null, checkGen = 0;
function stopCheck() {
  checkGen++;
  clearResume("check");
  if (checkPlayer) {
    checkPlayer.pause();
    checkPlayer.onended = null;
    checkPlayer = null;
  }
  if (checkUrl) {
    URL.revokeObjectURL(checkUrl);
    checkUrl = "";
  }
  checkId = "";
}
async function audition(id) {
  if (id === checkId) return;
  stopCheck();
  if (!id) return;
  checkId = id;
  const gen = checkGen;
  try {
    const r = await fetch("/api/test-audio/" + encodeURIComponent(id), {
      headers: { Authorization: "Bearer " + token },
    });
    if (!r.ok) throw Error(t("试音未就绪"));
    const blob = await r.blob();
    if (checkGen !== gen || !stageOwner) return;
    checkUrl = URL.createObjectURL(blob);
    const player = new Audio(checkUrl);
    checkPlayer = player;
    player.onended = () => {
      if (checkGen !== gen || !stageOwner) return;
      clearResume("check");
      fetch("/api/test-audio/" + encodeURIComponent(id) + "/" + client, {
        method: "POST",
        headers: { Authorization: "Bearer " + token },
      }).catch(() => {});
    };
    try {
      await player.play();
    } catch {
      if (checkGen !== gen || !stageOwner) return;
      holdResume("check", () => checkPlayer === player && stageOwner && player.play());
    }
  } catch {
    if (checkGen === gen) stopCheck();
  }
}
let rtcSupported = null,
  lastProbe = 0;
async function probeReceiver() {
  if (rtcSupported !== null || Date.now() - lastProbe < 60000) return;
  lastProbe = Date.now();
  try {
    const T = await loadSdk();
    const report = await T.isSupported();
    rtcSupported = report.detail.isWebRTCSupported && report.detail.isH264DecodeSupported;
  } catch {
    // The stage will retry a failed download while it is idle.
  }
}
let bgmStatusText = "idle";
let forceTakeover = false;
const pack = () => ({
  client,
  status: resumes.size ? "audio_blocked" : status,
  live_id: desired || null,
  fps: frameRate,
  width,
  height,
  rtc_supported: rtcSupported,
  force: forceTakeover,
  claim: !stageOwner,
  lease_epoch: leaseEpoch,
  claim_id: stageClaim?.id,
  bgm_status: bgmStatusText,
});
let trtcAudioMuted = false, danceAudio = false;
const dance = dancePlayer(client, () => token, active => {
  danceAudio = active;
  bgmAudioEl.muted = songAudioEl.muted = active;
  applyTrtcAudioMute(trtcAudioMuted);
});
function applyTrtcAudioMute(muted) {
  trtcAudioMuted = muted;
  muted ||= danceAudio;
  if (rtc) {
    try {
      rtc.muteRemoteAudio("*", muted);
    } catch {}
  }
  for (const el of picture.querySelectorAll("audio, video")) {
    try {
      el.muted = muted;
    } catch {}
  }
}

const clampVol = (v) => Math.max(0, Math.min(1, Number.isFinite(v) ? v : 1));

async function fetchAudioBlob(url, signal) {
  const r = await fetch(url, { headers: { Authorization: "Bearer " + token }, signal });
  if (!r.ok) throw Error("HTTP " + r.status);
  return r.blob();
}

const song = songPlayer({
  audio: songAudioEl, fetchBlob: fetchAudioBlob, owner: () => stageOwner,
  pauseBgm: pauseBgmNow, muteRtc: applyTrtcAudioMute, resumeBgm: () => applyBgmState(),
  blocked: fn => holdResume("song", fn), clearBlocked: () => clearResume("song"),
});

// =========================================================================
// Background Music (BGM) Player — Never drives Vidu; auto-ducks & auto-pauses
// =========================================================================
let bgmState = null;
let bgmUrl = "";
let bgmLoadedTrackId = "";
let bgmLoadingTrackId = "";
let bgmLoadSeq = 0;
let bgmLoadAbort;
let bgmRevision = null;
let bgmRampTimer = 0;
let bgmAutoplayBlocked = false;
let bgmPlayTask, bgmWavSeq, pendingAdvance, advancingSeq;
let bgmCodecError = "";

function pauseBgmNow() {
  bgmAutoplayBlocked = false;
  clearResume("bgm");
  clearInterval(bgmRampTimer);
  if (bgmAudioEl && !bgmAudioEl.paused) {
    bgmAudioEl.pause();
  }
  if (bgmState?.enabled) bgmStatusText = "paused";
}

function rampBgmVolume(target, ms = 240) {
  if (!bgmAudioEl) return;
  clearInterval(bgmRampTimer);
  const start = bgmAudioEl.volume;
  const dest = clampVol(target);
  if (Math.abs(dest - start) < 0.01) {
    bgmAudioEl.volume = dest;
    return;
  }
  const steps = Math.max(1, Math.round(ms / 25));
  let step = 0;
  bgmRampTimer = setInterval(() => {
    if (!bgmAudioEl) {
      clearInterval(bgmRampTimer);
      return;
    }
    step++;
    if (step >= steps) {
      bgmAudioEl.volume = dest;
      clearInterval(bgmRampTimer);
    } else {
      bgmAudioEl.volume = clampVol(start + ((dest - start) * step) / steps);
    }
  }, 25);
}

function stopBgm() {
  bgmLoadSeq++;
  pendingAdvance = null;
  bgmCodecError = "";
  clearResume("bgm");
  bgmLoadAbort?.abort();
  bgmLoadingTrackId = "";
  bgmAutoplayBlocked = false;
  bgmStatusText = "idle";
  clearInterval(bgmRampTimer);
  if (bgmAudioEl) {
    bgmAudioEl.pause();
    bgmAudioEl.onended = null;
    bgmAudioEl.removeAttribute("src");
    bgmAudioEl.load();
  }
  if (bgmUrl) {
    URL.revokeObjectURL(bgmUrl);
    bgmUrl = "";
  }
  bgmLoadedTrackId = "";
}

function bgmPaused() {
  return bgmState?.paused_for_dance || bgmState?.paused_for_song || dance.active() || song.active();
}

function queueBgmResume(st, seq) {
  bgmStatusText = "blocked";
  if (bgmAutoplayBlocked) return;
  bgmAutoplayBlocked = true;
  holdResume("bgm", () => {
    if (!currentBgm(st, seq) || !bgmAutoplayBlocked || bgmPaused()) return;
    bgmAutoplayBlocked = false;
    clearResume("bgm");
    return startBgmPlay(st, seq);
  });
}

function currentBgm(st, seq) {
  return stageOwner && seq === bgmLoadSeq && st.revision === bgmState?.revision && st.track_id === bgmState.track_id;
}
function loadBgmBlob(st, seq, blob) {
  if (bgmUrl) URL.revokeObjectURL(bgmUrl);
  const url = bgmUrl = URL.createObjectURL(blob);
  bgmAudioEl.src = url;
  bgmAudioEl.volume = targetBgmVolume(bgmState);
  bgmAudioEl.onended = () => {
    if (!currentBgm(st, seq) || bgmUrl !== url) return;
    bgmStatusText = "loading";
    advanceStageBgm(st, seq).catch(() => {});
  };
  bgmAudioEl.load();
}
function startBgmPlay(st, seq) {
  if (bgmPlayTask?.seq === seq) return bgmPlayTask.promise;
  const task = { seq };
  bgmPlayTask = task;
  task.promise = playBgm(st, seq).finally(() => {
    if (bgmPlayTask === task) bgmPlayTask = null;
  });
  return task.promise;
}
async function playBgm(st, seq) {
  if (!currentBgm(st, seq)) return;
  if (bgmPaused() || !bgmState?.enabled) {
    bgmStatusText = "paused";
    return;
  }
  try {
    await bgmAudioEl.play();
    if (currentBgm(st, seq)) {
      if (bgmPaused()) return pauseBgmNow();
      bgmStatusText = "playing";
      bgmAutoplayBlocked = false;
      clearResume("bgm");
    }
  } catch (err) {
    if (!currentBgm(st, seq) || bgmPaused() || err?.name === "AbortError") return;
    if (err?.name === "NotAllowedError") {
      queueBgmResume(st, seq);
      return;
    }
    // Unsupported browser codec (e.g. FLAC/Ogg in Safari): auto-fallback to universal 48kHz stereo WAV!
    if (bgmWavSeq !== seq) {
      bgmStatusText = "loading";
      try {
        const wavBlob = await fetchAudioBlob(
          "/api/stage/bgm/" + encodeURIComponent(st.track_id) + "/wav", bgmLoadAbort.signal,
        );
        if (!currentBgm(st, seq)) return;
        bgmWavSeq = seq;
        loadBgmBlob(st, seq, wavBlob);
        await playBgm(st, seq);
        return;
      } catch (wavErr) {
        if (!currentBgm(st, seq) || bgmPaused()) return;
        bgmStatusText = "error:" + (wavErr?.message || t("音频转码失败"));
        if (st.online) await advanceStageBgm(st, seq, true).catch(() => {});
        return;
      }
    }
    bgmStatusText = "error:" + (err?.name || t("无法播放"));
    if (err?.name === "NotSupportedError") bgmCodecError = bgmStatusText;
    if (st.online) await advanceStageBgm(st, seq, true).catch(() => {});
  }
}

async function advanceStageBgm(st, seq, failed = false) {
  if (!currentBgm(st, seq)) return;
  pendingAdvance ??= { st, seq, failed };
  if (advancingSeq === seq || bgmPaused()) return;
  advancingSeq = seq;
  try {
    const response = await fetch("/api/stage/bgm/next", {
      method: "POST",
      headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
      body: JSON.stringify({ client, lease_epoch: leaseEpoch, revision: st.revision, track_id: st.track_id, failed: failed ? st.track_id : null }),
      signal: AbortSignal.timeout(5000),
    });
    if (!response.ok) throw new Error(response.statusText);
    const result = await response.json();
    if (!currentBgm(st, seq)) return;
    if (result.ok) pendingAdvance = null;
    if (result.bgm) handleStageEvent({ ...result, event: "bgm_state" });
  } finally {
    if (advancingSeq === seq) advancingSeq = null;
  }
}

function targetBgmVolume(st) {
  const base = clampVol(st.volume ?? 0.25);
  return st.ducked ? base * clampVol(st.duck_percent ?? 0.3) : base;
}

async function applyBgmState(nextState) {
  if (nextState) {
    const replaced = bgmRevision !== nextState.revision || bgmState?.track_id !== nextState.track_id;
    bgmState = nextState;
    if (replaced) {
      stopBgm();
      bgmRevision = nextState.revision;
    }
  }
  const st = bgmState;
  if (!stageOwner || !st || !st.enabled || !st.track_id) {
    stopBgm();
    return;
  }
  if (bgmPaused()) {
    pauseBgmNow();
    return;
  }
  if (pendingAdvance) {
    const { st, seq, failed } = pendingAdvance;
    await advanceStageBgm(st, seq, failed).catch(() => {});
    return;
  }
  if (bgmCodecError) { bgmStatusText = bgmCodecError; return; }
  const targetVol = targetBgmVolume(st);

  if (bgmLoadedTrackId === st.track_id && bgmUrl) {
    if (bgmAudioEl.paused && !bgmAutoplayBlocked) {
      bgmAudioEl.volume = Math.min(bgmAudioEl.volume, targetVol);
      const seq = bgmLoadSeq;
      await startBgmPlay(st, seq);
      if (!currentBgm(st, seq) || bgmPaused()) return;
    }
    if (!bgmAudioEl.paused) {
      bgmStatusText = "playing";
      rampBgmVolume(targetBgmVolume(bgmState), bgmState.ducked ? 180 : 320);
    }
    return;
  }

  // Already fetching this exact track — do NOT abort & restart on 1s heartbeat polls!
  if (bgmLoadingTrackId === st.track_id) {
    return;
  }

  const seq = ++bgmLoadSeq;
  bgmLoadAbort?.abort();
  bgmLoadAbort = new AbortController();
  const trackId = st.track_id;
  bgmLoadingTrackId = trackId;
  bgmAutoplayBlocked = false;
  bgmStatusText = "loading";
  clearInterval(bgmRampTimer);
  bgmAudioEl.pause();
  bgmAudioEl.onended = null;
  if (bgmUrl) {
    URL.revokeObjectURL(bgmUrl);
    bgmUrl = "";
  }
  bgmLoadedTrackId = "";
  try {
    const blob = await fetchAudioBlob("/api/stage/bgm/" + encodeURIComponent(trackId), bgmLoadAbort.signal);
    if (!currentBgm(st, seq)) return;
    loadBgmBlob(st, seq, blob);
    bgmLoadedTrackId = trackId;
    await startBgmPlay(st, seq);
  } catch (err) {
    if (currentBgm(st, seq)) {
      bgmStatusText = "error:" + (err?.message || t("加载失败"));
      if (st.online) await advanceStageBgm(st, seq, true).catch(() => {});
    }
  } finally {
    if (seq === bgmLoadSeq) bgmLoadingTrackId = "";
  }
}

// Stage events
let sseAbort = null;
const accept = mediaClock();
let serverBootId = "", leaseEpoch = 0, pageEpoch = 0, pageActive = true;
let stageClaim = null;
function releaseOutput(revoke = false) {
  if (revoke && stageClaim) {
    fetch("/api/output", {
      method: "POST", keepalive: true,
      headers: { Authorization: "Bearer " + stageClaim.token, "Content-Type": "application/json" },
      body: JSON.stringify({ ...pack(), status: "released", claim: false, force: false }),
    }).catch(() => {});
  }
  clearTimeout(stageClaim?.timer);
  stageClaim = null;
  pageEpoch++;
  frames.reset();
  sseAbort?.abort();
  sseAbort = null;
  stageOwner = false;
  captions.clear();
  bgmState = null;
  dance.sync(null);
  stopCheck();
  song.stop();
  stopBgm();
  if (rtc || desired) void leave();
  resumes.clear();
  updateResume();
  if (occupiedNotice) occupiedNotice.hidden = false;
  document.title = t("Vorela · 舞台已被占用");
}
function handleStageEvent(msg) {
  if (!pageActive || !msg || msg.boot_id !== serverBootId) return;
  if (!Number.isSafeInteger(msg.lease_epoch) || msg.lease_epoch < leaseEpoch) return;
  if (msg.lease_epoch > leaseEpoch) {
    if (!accept("lease", msg)) return;
    const sameLease = stageOwner && msg.stage_client === client && msg.lease_start_epoch === stageClaim.startEpoch;
    leaseEpoch = msg.lease_epoch;
    if (!sameLease) {
      releaseOutput();
      return;
    }
  }
  if (!stageOwner || msg.event === "stage_release" ||
      (msg.stage_client !== undefined && msg.stage_client !== client)) return;
  switch (msg.event) {
    case "dance_state":
      if (accept("dance", msg)) {
        const duringDance = dance.active() || msg.dance;
        dance.sync(msg.dance ?? null);
        if (duringDance) {
          if (accept("subtitle", msg)) captions.clear();
          else captions.render();
        }
        if (msg.dance) stopCheck();
        applyBgmState();
      }
      break;
    case "subtitle_state":
      if (accept("subtitle", msg)) captions.sync(msg);
      break;
    case "song_prepare":
    case "song_play":
      if (accept("song", msg)) song.sync(msg);
      break;
    case "song_stop":
      if (accept("song", msg)) song.stop();
      break;
    case "bgm_state":
      if (msg.bgm && accept("bgm", msg)) applyBgmState(msg.bgm);
      break;
  }
}
function extendLease(claim, sentAt) {
  const deadline = Math.max(claim.deadline, sentAt + 10000);
  const remaining = Math.ceil(deadline - performance.now());
  if (remaining <= 0) {
    releaseOutput(true);
    return false;
  }
  if (deadline > claim.deadline) {
    claim.deadline = deadline;
    clearTimeout(claim.timer);
    claim.timer = setTimeout(() => {
      if (stageClaim === claim && claim.deadline === deadline) releaseOutput(true);
    }, remaining);
  }
  return true;
}
function acceptHeartbeat(v, request, sentAt) {
  const claim = stageClaim;
  if (!claim || request.claim_id !== claim.id) return false;
  if (!Number.isSafeInteger(v.lease_epoch) || typeof v.owner !== "boolean") return false;
  if (v.owner) {
    const start = stageOwner ? claim.startEpoch : v.lease_epoch;
    if (v.claim_id !== claim.id || v.lease_start_epoch !== start || v.lease_epoch < start) return false;
    // A renewal confirms the lifetime of this grant independently of its media snapshot.
    if (stageOwner && !extendLease(claim, sentAt)) return false;
  }
  if (v.lease_epoch < leaseEpoch || !accept("lease", v)) return false;
  leaseEpoch = v.lease_epoch;
  if (!v.owner) {
    if (request.force && leaseEpoch !== request.lease_epoch) forceTakeover = true;
    releaseOutput();
    return false;
  }
  if (stageOwner) return true;
  if (!extendLease(claim, sentAt)) return false;
  claim.startEpoch = v.lease_start_epoch;
  stageOwner = true;
  return true;
}
async function poll() {
  const page = pageEpoch;
  if (!token || pollPage === page || !pageActive) return;
  pollPage = page;
  const currentPage = () => pageActive && pageEpoch === page;
  try {
    observe();
    const sentAt = performance.now();
    if (!stageOwner) stageClaim = { id: crypto.randomUUID(), token, deadline: 0 };
    const reqBody = pack();
    forceTakeover = false;
    const r = await fetch("/api/output", {
      method: "POST",
      headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
      body: JSON.stringify(reqBody),
      signal: AbortSignal.timeout(4500),
    });
    if (!r.ok) throw Error("output rejected");
    const v = await r.json();
    if (!currentPage()) return;
    if (serverBootId && v.boot_id && serverBootId !== v.boot_id) {
      location.reload();
      return;
    }
    if (v.boot_id) serverBootId = v.boot_id;
    if (!acceptHeartbeat(v, reqBody, sentAt)) return;
    if (occupiedNotice) occupiedNotice.hidden = true;
    document.title = t("Vorela · 舞台输出");
    dispatchSnapshot(v, handleStageEvent);
    if (!sseAbort) {
      // The opening snapshot covers media changes made while the claim was in flight.
      sseAbort = new AbortController();
      const { signal } = sseAbort;
      readStageEvents(token, signal, msg => {
        if (currentPage() && !signal.aborted) handleStageEvent(msg);
      });
    }
    if (!v.rtc || !v.live_id) {
      if (rtc || desired) await leave();
      if (!currentPage() || !stageOwner) return;
      probeReceiver();
      audition(dance.active() ? "" : (v.check || ""));
      return;
    }
    if (checkId) stopCheck();
    if (desired && desired !== v.live_id) await leave();
    if (!currentPage() || !stageOwner) return;
    if (!rtc && !joining) join(v.live_id, v.rtc);
  } catch {
    if (currentPage() && !stageOwner && stageClaim) releaseOutput(true);
    else if (currentPage() && (rtc || desired)) await leave();
  } finally {
    if (pollPage === page) pollPage = null;
  }
}
window.addEventListener("pagehide", () => {
  pageActive = false;
  releaseOutput(true);
});
let pollTimer = 0;
function startPolling() {
  if (stageNotice) stageNotice.hidden = true;
  document.body.classList.remove("no-token");
  releaseOutput(true);
  poll();
  if (!pollTimer) pollTimer = setInterval(poll, 1000);
}
if (takeoverBtn) {
  takeoverBtn.onclick = () => {
    releaseOutput(true);
    forceTakeover = true;
    // Unlock audio elements in this tab inside the click gesture.
    for (const el of [bgmAudioEl, songAudioEl]) {
      try {
        el.play().catch(() => {});
        el.pause();
      } catch {}
    }
    poll();
  };
}
window.addEventListener("pageshow", () => { if (!pageActive) { pageActive = true; startPolling(); } });
if (token) {
  startPolling();
} else if (stageNotice) {
  document.body.classList.add("no-token");
  stageNotice.hidden = false;
}
window.addEventListener("hashchange", () => {
  const next = location.hash.slice(1);
  if (!next) return;
  token = next;
  sessionStorage.setItem("vorela.stage", next);
  history.replaceState(null, "", location.pathname);
  startPolling();
});
