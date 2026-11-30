import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import vm from "node:vm";
import { songPlayer } from "../web/stage-song.js";
import { dispatchSnapshot, mediaClock } from "../web/stage-events.js";

const turn = () => new Promise(resolve => setImmediate(resolve));
const error = name => Object.assign(new Error(name), { name });
function element() {
  return {
    hidden: false, paused: true, currentTime: 0, volume: 1, classList: { remove() {}, add() {} },
    load() {}, remove() {}, append(child) { this.child = child; }, querySelector() {}, querySelectorAll() { return []; },
    removeAttribute(key) { delete this[key]; }, replaceChildren() {}, pause() { this.paused = true; },
    async play() { this.paused = false; },
  };
}
const msg = (id, state = "play", fields = {}) => ({ playback_id: id, track_id: id, state, ...fields });
function singer(play, fetch = async () => new Blob(["audio"])) {
  const audio = element(), requests = [], retries = [];
  let owns = true;
  audio.play = play;
  const song = songPlayer({ audio, owner: () => owns, pauseBgm() {}, resumeBgm() {}, muteRtc() {},
    fetchBlob: (path, signal) => { requests.push(path); return fetch(path, signal); }, blocked: f => retries.push(f) });
  return { song, audio, requests, retries, lose: () => { owns = false; } };
}

test("stopping a pending play or preparing its successor prevents a stale WAV fallback", async () => {
  for (const name of ["AbortError", "NotSupportedError"]) {
    const playing = Promise.withResolvers();
    const { song, audio, requests } = singer(() => playing.promise);
    const old = song.sync(msg("old"));
    await turn();
    song.stop();
    await song.sync(msg("new", "prepare", { volume: 0.34 }));
    const nextSrc = audio.src;
    playing.reject(error(name));
    await old;
    assert.deepEqual(requests, ["/api/stage/track/old", "/api/stage/track/new"]);
    assert.equal(audio.src, nextSrc);
    assert.equal(audio.volume, 0.34);
    song.stop();
  }
});

test("AbortError while still owner cancels play without WAV or a manual resume", async () => {
  const { song, requests, retries } = singer(async () => { throw error("AbortError"); });
  await song.sync(msg("old"));
  assert.deepEqual(requests, ["/api/stage/track/old"]);
  assert.equal(retries.length, 0);
  song.stop();
});

test("late fetch, WAV decode and manual autoplay callbacks are bound to their owner and generation", async () => {
  const fallback = Promise.withResolvers();
  const { song, audio, requests } = singer(async () => { throw error("NotSupportedError"); },
    async path => path.endsWith("/wav") ? fallback.promise : new Blob(["audio"]));
  const old = song.sync(msg("a"));
  await turn();
  assert.equal(requests.at(-1), "/api/stage/track/a/wav");
  await song.sync(msg("b", "prepare"));
  const src = audio.src;
  fallback.resolve(new Blob(["wav"]));
  await old;
  assert.equal(audio.src, src);
  song.stop();
  let calls = 0;
  const blocked = singer(async () => { calls++; throw error("NotAllowedError"); });
  await blocked.song.sync(msg("one"));
  const retry = blocked.retries[0];
  await blocked.song.sync(msg("two", "prepare"));
  await retry();
  await blocked.song.sync(msg("two"));
  blocked.lose();
  await blocked.retries.at(-1)();
  assert.equal(calls, 2);
  blocked.song.stop();
});

test("volume saved during prepare survives loading and playing the same song only seeks forward", async () => {
  const data = Promise.withResolvers();
  let plays = 0;
  const { song, audio } = singer(async () => { plays++; }, () => data.promise);
  const prepare = song.sync(msg("a", "prepare", { volume: 0.91 }));
  const play = song.sync(msg("a", "play", { volume: 0.32, elapsed_ms: 18000 }));
  data.resolve(new Blob(["song"]));
  await Promise.all([prepare, play]);
  assert.equal(audio.volume, 0.32);
  assert.equal(audio.currentTime, 18);
  await song.sync(msg("a", "play", { elapsed_ms: 17000 }));
  await song.sync(msg("a", "play", { elapsed_ms: 18500 }));
  assert.equal(audio.currentTime, 18);
  await song.sync(msg("a", "play", { elapsed_ms: 20500 }));
  assert.equal(audio.currentTime, 20.5);
  assert.equal(plays, 1);
  song.stop();
});

const source = await readFile(new URL("../web/stage.js", import.meta.url), "utf8");
const captionsSource = await readFile(new URL("../web/stage-captions.js", import.meta.url), "utf8");
const danceSource = await readFile(new URL("../web/stage-dance.js", import.meta.url), "utf8");
const frameSource = await readFile(new URL("../web/stage-frame.js", import.meta.url), "utf8");
function grant(opts, epoch, snapshot = {}) {
  return { boot_id: "boot", media_version: 1, ...snapshot, owner: true, lease_epoch: epoch,
    lease_start_epoch: epoch, claim_id: JSON.parse(opts.body).claim_id };
}
async function stage(firstHeartbeat, createElement = element) {
  const elements = new Map(), requests = [], timers = [], timeouts = [], listeners = {};
  let now = 0;
  let start = Date.now();
  const wallTime = () => start + now;
  const rollBackClock = ms => { start -= ms; };
  function advanceTo(time) {
    assert.ok(time >= now);
    now = time;
    for (const timer of timers) {
      if (timer.active && timer.due <= time) {
        timer.active = false;
        timer.fn();
      }
    }
  }
  const node = id => { if (!elements.has(id)) elements.set(id, element()); return elements.get(id); };
  const response = value => ({ ok: true, json: async () => value, blob: async () => new Blob(["audio"]) });
  const streams = [], check = element();
  const network = { audio: () => response({}), heartbeat: firstHeartbeat ?? (opts => response(grant(opts, 1))), receipt: () => response({}), advance: () => response({}) };
  const context = vm.createContext({
    Audio: class { constructor() { return check; } }, songPlayer, dispatchSnapshot, mediaClock, readStageEvents(token, signal, event) { streams.push({ signal, event }); }, crypto, URL, AbortController, t: s => s,
    AbortSignal: { timeout(ms) { const c = new AbortController(); timeouts.push({ ms, c }); return c.signal; } },
    location: { hash: "", pathname: "/stage", reload() {} }, sessionStorage: { getItem: () => "token", removeItem() {} },
    document: { getElementById: node, createElement, body: element() },
    window: { addEventListener: (name, fn) => { listeners[name] = fn; }, TRTC: { isSupported: async () => ({ detail: {} }) } },
    Date: class extends Date { static now() { return wallTime(); } }, performance: { now: () => now },
    setTimeout(fn, ms) { timers.push({ fn, ms, due: now + ms, active: true }); return timers.length; },
    clearTimeout(id) { if (timers[id - 1]) timers[id - 1].active = false; },
    setInterval() { return 1; }, clearInterval() {},
    fetch: async (url, opts) => {
      requests.push({ url, opts });
      if (url === "/api/output") return network.heartbeat(opts);
      if (url.startsWith("/api/stage/dance/")) return network.receipt(opts);
      if (url === "/api/stage/bgm/next") return network.advance(opts);
      return network.audio(url, opts);
    },
  });
  // Run the production entry point against deterministic DOM, HTTP and timer boundaries.
  const app = vm.runInContext(frameSource.replace("export function", "function") + "\n" +
    captionsSource.replace("export function", "function") + "\n" +
    danceSource.replace("export function", "function") + "\n" +
    source.replace(/^import .*;$/gm, "") + "\n;({ poll, client, handleStageEvent, acceptHeartbeat, leave, join, frame })", context);
  await turn();
  const boot = grant(requests[0].opts, 1);
  const send = (version, event, fields = {}) => app.handleStageEvent({ boot_id: boot.boot_id, lease_epoch: boot.lease_epoch, media_version: version, event, ...fields });
  return { app, send, node, requests, network, advanceTo, timers, timeouts, listeners, response, boot, streams, check, wallTime, rollBackClock, rtcSdk: context.window.TRTC };
}
const bgm = (id, revision, paused = false) => ({ enabled: true, track_id: id, revision, online: true, paused_for_dance: paused });

function connectableRtc(sdk) {
  Object.assign(sdk, { EVENT: {}, TYPE: {}, create: () => ({
    on() {}, async enterRoom() {}, async exitRoom() {}, muteRemoteAudio() {}, destroy() {},
  }) });
}

test("a delayed heartbeat or resubscribed event at a newer BGM version cannot renew a caption", async () => {
  const { app, send, node, rtcSdk, network, boot, response, advanceTo, wallTime } = await stage();
  const rtc = { channel_id: "42" }, sub = node("sub");
  const line = { live_id: "room", subtitle: "on air", subtitle_until: wallTime() + 300, subtitle_ttl_ms: 300 };
  connectableRtc(rtcSdk);
  send(2, "subtitle_state", line);
  assert.equal(sub.textContent, "");
  await app.join("room", rtc);
  assert.equal(sub.textContent, line.subtitle);
  advanceTo(100);
  const slow = Promise.withResolvers();
  network.heartbeat = () => slow.promise;
  const poll = app.poll();
  send(3, "bgm_state", { bgm: { enabled: false } });
  advanceTo(299);
  assert.equal(sub.textContent, line.subtitle);
  advanceTo(300);
  assert.equal(sub.textContent, "");
  slow.resolve(response({ ...boot, rtc, media_version: 3, ...line, subtitle_ttl_ms: 200 }));
  await poll;
  assert.equal(sub.textContent, "");
  send(4, "subtitle_state", line);
  assert.equal(sub.textContent, "");

  const fresh = { ...line, subtitle_until: wallTime() + 500, subtitle_ttl_ms: 500 };
  send(6, "subtitle_state", fresh);
  network.heartbeat = () => response({ ...boot, rtc, media_version: 5, ...line });
  await app.poll();
  assert.equal(sub.textContent, fresh.subtitle, "a new utterance can repeat the same words");
  send(7, "subtitle_state", { live_id: "room", subtitle: "", subtitle_until: 0, subtitle_ttl_ms: 0 });
  assert.equal(sub.textContent, "", "turning off captions clears immediately");
  send(6, "subtitle_state", fresh);
  assert.equal(sub.textContent, "");
});

test("first heartbeat and first SSE after clock rollback use the server's monotonic caption deadline", async () => {
  for (const firstInHeartbeat of [true, false]) {
    const slow = Promise.withResolvers();
    const { boot, node, response, advanceTo, wallTime, rollBackClock, rtcSdk, streams } = await stage(() => slow.promise);
    connectableRtc(rtcSdk);
    const serverTime = 8500;
    const line = { live_id: "room", subtitle: "expired in transit", subtitle_until: wallTime() + 120,
      subtitle_ttl_ms: 120, subtitle_deadline_ms: serverTime + 120 };
    advanceTo(400);
    rollBackClock(1000);
    slow.resolve(response({ ...boot, ...(firstInHeartbeat ? line : {}), live_id: "room", server_time_ms: serverTime,
      media_version: 8, rtc: { channel_id: "42" } }));
    await turn();
    assert.equal(node("sub").textContent, "");
    streams[0].event({ ...boot, ...line, event: "subtitle_state", media_version: 9 });
    assert.equal(node("sub").textContent, "");
    streams[0].event({ ...boot, ...line, event: "subtitle_state", media_version: 10, subtitle: "still current",
      subtitle_until: wallTime() + 160, subtitle_ttl_ms: 160, subtitle_deadline_ms: serverTime + 560 });
    assert.equal(node("sub").textContent, "still current", "a fresh utterance after the rollback is visible");
    advanceTo(560);
    assert.equal(node("sub").textContent, "");
  }
});

test("a faster heartbeat after rollback cannot revive a caption already cleared at 950ms", async () => {
  const first = Promise.withResolvers();
  const { app, boot, send, node, response, network, advanceTo, wallTime, rollBackClock, rtcSdk } = await stage(() => first.promise);
  const line = { ...boot, rtc: { channel_id: "42" }, live_id: "room", subtitle: "same words",
    subtitle_until: wallTime() + 1200, subtitle_deadline_ms: 1200, subtitle_ttl_ms: 950 };
  connectableRtc(rtcSdk);
  advanceTo(250);
  rollBackClock(1000);
  first.resolve(response({ ...line, server_time_ms: 250 }));
  await turn();
  assert.equal(node("sub").textContent, line.subtitle);
  advanceTo(950);
  assert.equal(node("sub").textContent, "");
  advanceTo(1000);
  network.heartbeat = () => response({ ...line, server_time_ms: 1000, subtitle_ttl_ms: 200 });
  await app.poll();
  assert.equal(node("sub").textContent, "");
  send(2, "subtitle_state", { live_id: "room", subtitle: "" });
  send(3, "subtitle_state", { ...line, media_version: 3 });
  assert.equal(node("sub").textContent, "");
});

test("captions follow the RTC room and clear on dance preparation, session changes and lease release", async () => {
  const { app, send, node, rtcSdk, timers, listeners, wallTime } = await stage();
  const sub = node("sub"), rtc = { channel_id: "42" };
  const line = { live_id: "room", subtitle: "speaking", subtitle_until: wallTime() + 1000, subtitle_ttl_ms: 1000 };
  connectableRtc(rtcSdk);
  await app.join("room", rtc);
  send(2, "subtitle_state", line);
  const timer = timers.at(-1);
  assert.equal(sub.textContent, line.subtitle);
  send(4, "dance_state", { dance: { id: "dance" } });
  assert.equal(sub.textContent, "");
  assert.equal(timer.active, false);
  send(5, "subtitle_state", line);
  assert.equal(sub.textContent, "");
  send(7, "dance_state", { dance: null });
  send(6, "subtitle_state", line);
  assert.equal(sub.textContent, "");
  send(7, "subtitle_state", line);
  assert.equal(sub.textContent, line.subtitle);
  await app.leave();
  await app.join("another room", rtc);
  assert.equal(sub.textContent, "");
  send(8, "subtitle_state", { ...line, live_id: "another room" });
  assert.equal(sub.textContent, line.subtitle);
  const active = timers.at(-1);
  listeners.pagehide();
  assert.equal(active.active, false);
  assert.equal(sub.textContent, "");
  send(9, "subtitle_state", line);
  assert.equal(sub.textContent, "");
});

test("Stage reuses one canvas and keeps one encoder or upload per page epoch", async () => {
  const sizes = [], encoders = [], uploads = [];
  let canvases = 0, contexts = 0;
  const canvas = {
    get width() { return this.w; }, set width(w) { this.w = w; sizes.push(["w", w]); },
    get height() { return this.h; }, set height(h) { this.h = h; sizes.push(["h", h]); },
    getContext(type) { assert.equal(type, "2d"); contexts++; return { drawImage() {} }; },
    toBlob(done) { encoders.push(() => done(new Blob(["frame"]))); },
  };
  const { app, listeners, network, boot } = await stage(undefined, tag => {
    if (tag !== "canvas") return element();
    canvases++;
    return canvas;
  });
  network.audio = (url, opts) => {
    assert.equal(url, "/api/frame/" + app.client + "/live");
    assert.equal(opts.method, "PUT");
    const result = Promise.withResolvers();
    uploads.push({ ...result, signal: opts.signal, claimId: opts.headers["x-stage-claim-id"] });
    return result.promise;
  };
  const video = { videoWidth: 1280, videoHeight: 720 };
  const frame = () => app.frame(video, "live");
  const first = frame();
  await frame();
  assert.equal(encoders.length, 1);
  encoders[0]();
  await turn();
  await frame();
  assert.equal(uploads.length, 1);
  assert.equal(uploads[0].claimId, boot.claim_id);
  assert.equal(encoders.length, 1);
  uploads[0].resolve();
  await first;
  const staleEncode = frame();
  listeners.pagehide();
  await frame();
  assert.equal(encoders.length, 2);
  listeners.pageshow();
  await turn();
  const restored = frame();
  encoders[1]();
  await staleEncode;
  await frame();
  assert.equal(encoders.length, 3);
  assert.equal(uploads.length, 1);
  encoders[2]();
  await turn();
  assert.equal(uploads.length, 2);
  assert.ok(uploads[1].claimId && uploads[1].claimId !== boot.claim_id);
  listeners.pagehide();
  assert.equal(uploads[1].signal.aborted, true);
  listeners.pageshow();
  await turn();
  video.videoHeight = 960;
  const resized = frame();
  uploads[1].resolve();
  await restored;
  await frame();
  assert.equal(encoders.length, 4, "late completion cannot unlock the new epoch");
  encoders[3]();
  await turn();
  uploads[2].reject(Error("upload failed"));
  await assert.rejects(resized, /upload failed/);
  const retry = frame();
  encoders[4]();
  await turn();
  uploads[3].resolve();
  await retry;
  assert.equal(canvases, 1);
  assert.equal(contexts, 1);
  assert.deepEqual(sizes, [["w", 480], ["h", 270], ["h", 360]]);
});

test("an encoding or PUT deadline releases the capture slot and ignores late completions", async () => {
  const encoders = [], uploads = [];
  const canvas = { getContext: () => ({ drawImage() {} }), toBlob: done => encoders.push(done) };
  const { app, advanceTo, network } = await stage(undefined, () => canvas);
  network.audio = (url, opts) => {
    assert.ok(url.startsWith("/api/frame/"));
    const result = Promise.withResolvers();
    uploads.push({ ...result, signal: opts.signal });
    return result.promise;
  };
  const frame = () => app.frame({ videoWidth: 320, videoHeight: 180 }, "live");
  const stalledEncoder = frame();
  advanceTo(4500);
  await stalledEncoder;
  const stalledUpload = frame();
  encoders[0](new Blob(["late"]));
  await turn();
  assert.equal(uploads.length, 0);
  encoders[1](new Blob(["second"]));
  await turn();
  advanceTo(9000);
  await stalledUpload;
  assert.equal(uploads[0].signal.aborted, true);
  const fresh = frame();
  uploads[0].resolve();
  await frame();
  assert.equal(encoders.length, 3);
  encoders[2](new Blob(["fresh"]));
  await turn();
  assert.equal(uploads.length, 2);
  assert.equal(uploads[1].signal.aborted, false);
  uploads[1].resolve();
  await fresh;
});

test("a delayed heartbeat cannot roll back newer SSE; a snapshot can fill other players at the same version", async () => {
  const { app, send, node, network, boot, response } = await stage();
  const slow = Promise.withResolvers();
  network.heartbeat = () => slow.promise;
  const poll = app.poll();
  send(8, "song_play", msg("new", "play", { elapsed_ms: 18000 }));
  slow.resolve(response({ ...boot, media_version: 7, song: null, bgm: bgm("music", 1) }));
  await poll;
  await turn();
  assert.ok(node("songAudio").src);
  send(8, "song_play", msg("new", "play", { elapsed_ms: 17000 }));
  assert.equal(node("songAudio").currentTime, 18);
  send(9, "song_stop");
  send(8, "song_play", msg("new"));
  await turn();
  assert.equal(node("songAudio").src, undefined);
  assert.ok(node("bgmAudio").src);
});

test("ended and failed callbacks retain their original BGM track, revision and load sequence", async () => {
  const { send, node, requests } = await stage();
  const audio = node("bgmAudio");
  const playing = Promise.withResolvers();
  audio.play = () => playing.promise;
  send(2, "bgm_state", { bgm: bgm("old", 1) });
  await turn();
  const oldEnded = audio.onended;
  send(3, "bgm_state", { bgm: bgm("b-track", 2, true) });
  playing.reject(error("NotSupportedError"));
  oldEnded();
  await turn();
  assert.equal(requests.filter(r => r.url.endsWith("/wav") || r.url.endsWith("/next")).length, 0);
  audio.play = async () => { audio.paused = false; };
  send(4, "bgm_state", { bgm: bgm("b-track", 2) });
  await turn();
  const previousRevision = audio.onended;
  send(5, "bgm_state", { bgm: bgm("b-track", 3) });
  await turn();
  oldEnded();
  previousRevision();
  assert.equal(requests.filter(r => r.url === "/api/stage/bgm/next").length, 0);
  audio.onended();
  await turn();
  const advances = requests.filter(r => r.url === "/api/stage/bgm/next");
  assert.equal(advances.length, 1);
  assert.deepEqual(JSON.parse(advances[0].opts.body), { client: JSON.parse(requests[0].opts.body).client,
    track_id: "b-track", lease_epoch: 1, revision: 3, failed: null });
});

test("takeover and local lease expiry stop media immediately, including a late owner heartbeat", async () => {
  for (const loss of ["release", "expire", "not-owner"]) {
    const { send, node, app, network, response, boot, advanceTo } = await stage();
    send(2, "bgm_state", { bgm: bgm("music", 0) });
    await turn();
    send(3, "song_play", msg("song"));
    send(4, "dance_state", { dance: { id: "dance" } });
    await turn();
    const video = node("danceLayer").child;
    assert.ok(video.src && node("songAudio").src && node("bgmAudio").src);
    if (loss === "expire") advanceTo(10000);
    if (loss === "not-owner") { network.heartbeat = () => response({ ...boot, owner: false, media_version: 6 }); await app.poll(); }
    if (loss === "release") {
      const stale = Promise.withResolvers();
      network.heartbeat = () => stale.promise;
      const pending = app.poll();
      send(6, "stage_release", { client: app.client, lease_epoch: 2 });
      stale.resolve(response({ ...boot, media_version: 5, song: msg("song"), dance: { id: "dance" } }));
      await pending;
    }
    assert.equal(video.src, undefined);
    assert.equal(node("songAudio").src, undefined);
    assert.equal(node("bgmAudio").src, undefined);
  }
});

test("a stalled playing receipt times out and releases the terminal receipt", async () => {
  const { send, node, network, timeouts, response } = await stage();
  const reports = [];
  network.receipt = ({ signal, body }) => {
    const { state } = JSON.parse(body);
    reports.push(state);
    if (state === "ended") return response({});
    return new Promise((_, reject) => signal.addEventListener("abort", () => reject(error("AbortError"))));
  };
  send(2, "dance_state", { dance: { id: "dance" } });
  const video = node("danceLayer").child;
  video.onplaying();
  video.onended();
  assert.deepEqual(reports, ["playing"]);
  timeouts.find(t => t.ms === 4000).c.abort();
  await turn();
  assert.deepEqual(reports, ["playing", "ended"]);
});

test("pagehide and pageshow invalidate outstanding polls, SSE readers and lease timers", async () => {
  const { app, streams, timers, requests, node, listeners, network, response, boot } = await stage();
  const old = Promise.withResolvers(), oldStream = streams[0], staleTimer = timers.find(t => t.ms > 9000);
  const reports = () => requests.filter(r => r.url === "/api/output").map(r => JSON.parse(r.opts.body));
  assert.deepEqual([reports()[0].claim, reports()[0].lease_epoch], [true, 0]);
  network.heartbeat = opts => JSON.parse(opts.body).status === "released" ? response({}) : old.promise;
  const poll = app.poll();
  assert.deepEqual([reports().at(-1).claim, reports().at(-1).lease_epoch], [false, 1]);
  listeners.pagehide();
  assert.equal(oldStream.signal.aborted, true);
  assert.deepEqual([reports().at(-1).status, reports().at(-1).lease_epoch], ["released", 1]);
  network.heartbeat = opts => response(grant(opts, 3, { media_version: 3, song: msg("new") }));
  listeners.pageshow();
  await turn();
  assert.equal(reports().at(-1).claim, true);
  assert.equal(streams.length, 2);
  const src = node("songAudio").src;
  assert.ok(src);
  old.resolve(response({ ...boot, lease_epoch: 9, media_version: 99, owner: false }));
  await poll;
  staleTimer.fn();
  oldStream.event({ ...boot, lease_epoch: 8, media_version: 100, event: "song_stop" });
  assert.equal(node("songAudio").src, src);
  streams.at(-1).event({ ...boot, lease_epoch: 3, media_version: 4, event: "song_stop" });
  assert.equal(node("songAudio").src, undefined);
});

test("leaving RTC removes its own autoplay callbacks and preserves local retries", async () => {
  for (const source of ["song", "bgm", "check"]) {
    const { app, send, node, rtcSdk, network, boot, response, check } = await stage();
    const events = {}, rtcResumes = [];
    Object.assign(rtcSdk, {
      EVENT: { AUTOPLAY_FAILED: "blocked" }, TYPE: {},
      create: () => ({ on: (e, fn) => { events[e] = fn; }, async enterRoom() {}, async exitRoom() {}, destroy() {} }),
    });
    await app.join("room", { channel_id: "42" });
    events.blocked({ resume: () => rtcResumes.push(true) });
    const audio = source === "check" ? check : node(source + "Audio");
    let plays = 0;
    audio.play = async () => { if (++plays <= 2) throw error("NotAllowedError"); audio.paused = false; };
    if (source === "song") send(2, "song_play", msg("song"));
    if (source === "bgm") send(2, "bgm_state", { bgm: bgm("music", 1) });
    if (source === "check") {
      network.heartbeat = () => response({ ...boot, media_version: 2, check: "test-sound" });
      await app.poll();
    }
    await turn();
    assert.equal(plays, 1);
    await app.leave();
    const button = node("resume");
    assert.equal(button.hidden, false);
    await button.onclick();
    assert.equal(button.hidden, false, "a rejected local retry stays visible");
    await button.onclick();
    assert.equal(button.hidden, true);
    assert.equal(plays, 3);
    assert.deepEqual(rtcResumes, []);
  }
});

test("BGM retains an ended receipt across dance pause and retries server rejection without restarting the track", async () => {
  const { send, node, network, requests, response, boot } = await stage();
  const audio = node("bgmAudio"), retry = Promise.withResolvers();
  let plays = 0, advances = 0;
  audio.play = async () => { plays++; audio.paused = false; };
  network.advance = () => {
    advances++;
    return advances === 1 ? response({ ok: false }) : retry.promise;
  };
  send(2, "bgm_state", { bgm: bgm("a", 5) });
  await turn();
  send(3, "bgm_state", { bgm: bgm("a", 5, true) });
  const ended = audio.onended;
  ended();
  assert.equal(advances, 0);
  send(4, "bgm_state", { bgm: bgm("a", 5) });
  await turn();
  assert.equal(advances, 1);
  send(4, "bgm_state", { bgm: bgm("a", 5) });
  send(4, "bgm_state", { bgm: bgm("a", 5) });
  assert.equal(advances, 2);
  assert.equal(plays, 1);
  retry.resolve(response({ ...boot, ok: true, media_version: 5, bgm: bgm("b", 6) }));
  await turn();
  ended();
  assert.equal(plays, 2);
  assert.equal(advances, 2);
  assert.deepEqual(requests.filter(r => r.url.endsWith("/next")).map(r => JSON.parse(r.opts.body).track_id), ["a", "a"]);
});

test("repeated snapshots share an outstanding BGM WAV fallback and keep the decoded source across pauses", async () => {
  const { send, node, requests, network, response } = await stage();
  const audio = node("bgmAudio"), wav = Promise.withResolvers();
  network.audio = url => url.endsWith("/wav") ? wav.promise : response({});
  let plays = 0;
  audio.play = async () => { if (++plays === 1) throw error("NotSupportedError"); audio.paused = false; };
  send(2, "bgm_state", { bgm: bgm("music", 1) });
  await turn();
  for (let version = 3; version <= 7; version++) send(version, "bgm_state", { bgm: bgm("music", 1) });
  assert.equal(plays, 1);
  assert.equal(requests.filter(r => r.url.endsWith("/wav")).length, 1);
  send(8, "bgm_state", { bgm: bgm("music", 1, true) });
  wav.resolve(response({}));
  await turn();
  assert.equal(audio.paused, true);
  send(9, "bgm_state", { bgm: bgm("music", 1) });
  await turn();
  assert.equal(plays, 2);
  assert.equal(audio.paused, false);
  assert.equal(requests.filter(r => r.url.endsWith("/wav")).length, 1);
});

test("dance resumes at the server's elapsed position independently of a wall clock change", async () => {
  const { send, node } = await stage();
  send(2, "dance_state", { dance: { id: "dance", started: Date.now() + 3600000, elapsed_ms: 4250 } });
  const video = node("danceLayer").child;
  video.duration = 20;
  video.onloadedmetadata();
  assert.equal(video.currentTime, 4.25);
});

test("a rejected hidden-page poll cannot leave a restored RTC room or unlock its pending heartbeat", async () => {
  const { app, requests, listeners, network, response, rtcSdk } = await stage();
  const hidden = Promise.withResolvers(), current = Promise.withResolvers();
  let exits = 0;
  Object.assign(rtcSdk, { EVENT: {}, TYPE: {},
    create: () => ({ on() {}, async enterRoom() {}, async exitRoom() { exits++; }, destroy() {} }),
  });
  network.heartbeat = opts => JSON.parse(opts.body).status === "released" ? response({}) : hidden.promise;
  const oldPoll = app.poll();
  listeners.pagehide();
  network.heartbeat = opts => response(grant(opts, 3, { media_version: 4, live_id: "room", rtc: { channel_id: 42 } }));
  listeners.pageshow();
  await turn();
  network.heartbeat = () => current.promise;
  const newPoll = app.poll(), count = requests.length;
  hidden.reject(new Error("old connection closed"));
  await oldPoll;
  const duplicate = app.poll();
  assert.equal(exits, 0);
  assert.equal(requests.length, count);
  current.resolve(response(grant(requests.at(-1).opts, 3, { media_version: 5 })));
  await Promise.all([newPoll, duplicate]);
  assert.equal(exits, 1);
});

test("pagehide revokes the exact outstanding first claim and a restored page uses a fresh ID", async () => {
  const first = Promise.withResolvers();
  const { app, requests, network, response, listeners, boot, streams } = await stage(() => first.promise);
  const reports = () => requests.filter(r => r.url === "/api/output").map(r => JSON.parse(r.opts.body));
  const claim = reports()[0];
  assert.ok(claim.claim && claim.claim_id);
  network.heartbeat = () => response({ owner: false, lease_epoch: 0 });
  listeners.pagehide();
  const release = reports()[1];
  assert.deepEqual([release.client, release.claim_id, release.lease_epoch, release.status],
    [app.client, claim.claim_id, claim.lease_epoch, "released"]);
  assert.equal(requests[1].opts.keepalive, true);
  first.resolve(response(boot));
  await turn();
  assert.equal(streams.length, 0);
  network.heartbeat = opts => response(grant(opts, 2));
  listeners.pageshow();
  await turn();
  assert.notEqual(reports().at(-1).claim_id, claim.claim_id);
  assert.equal(streams.length, 1);
});

test("a claim epoch rollover keeps local media and the same grant until ownership actually changes", async () => {
  const { app, send, node, streams, network, requests, response, boot } = await stage();
  const dance = { id: "dance" };
  send(2, "dance_state", { dance });
  const video = node("danceLayer").child, src = video.src;
  assert.ok(src);
  const late = Promise.withResolvers();
  network.heartbeat = () => late.promise;
  const pending = app.poll();
  const current = { stage_client: app.client, lease_epoch: 2, lease_start_epoch: 1 };
  send(3, "dance_state", { ...current, dance });
  late.resolve(response({ ...boot, dance: null }));
  await pending;
  assert.equal(video.src, src);
  assert.equal(streams[0].signal.aborted, false);
  network.heartbeat = () => response({ ...boot, ...current, media_version: 3, dance });
  await app.poll();
  const reports = requests.filter(r => r.url === "/api/output").map(r => JSON.parse(r.opts.body));
  assert.deepEqual([reports.at(-1).claim, reports.at(-1).lease_epoch, reports.at(-1).claim_id],
    [false, 2, reports[0].claim_id]);
  assert.equal(node("danceLayer").child, video);
  assert.equal(streams.length, 1);
  // Even if the release event was lost, a snapshot from a new grant ends this one.
  send(4, "dance_state", { ...current, lease_epoch: 3, lease_start_epoch: 3, dance });
  assert.equal(video.src, undefined);
  assert.equal(streams[0].signal.aborted, true);
});

test("a late renewal from before an SSE rollover extends the lease without replaying its snapshot", async () => {
  const { app, send, node, requests, streams, network, advanceTo, timers, response, boot } = await stage();
  const releases = () => requests.filter(r => r.url === "/api/output")
    .map(r => JSON.parse(r.opts.body)).filter(r => r.status === "released");
  const oldTimer = timers.find(timer => timer.due === 10000);
  const late = Promise.withResolvers();
  network.heartbeat = () => late.promise;
  advanceTo(6000);
  const renewing = app.poll();
  const request = JSON.parse(requests.at(-1).opts.body);
  assert.deepEqual([request.claim, request.claim_id, request.lease_epoch], [false, boot.claim_id, 1]);

  advanceTo(8000);
  send(3, "dance_state", { stage_client: app.client, lease_start_epoch: 1, lease_epoch: 2, dance: { id: "current" } });
  const video = node("danceLayer").child;
  video.onloadedmetadata();
  video.onplaying();
  advanceTo(9500);
  late.resolve(response({ ...boot, media_version: 2, dance: null, song: msg("obsolete") }));
  await renewing;
  await turn();

  advanceTo(10001);
  oldTimer.fn(); // A callback queued before cancellation must also be harmless.
  advanceTo(15999);
  assert.equal(video.src, "/dance-video/current");
  assert.equal(video.paused, false);
  assert.equal(node("songAudio").src, undefined);
  assert.equal(streams.length, 1);
  assert.equal(streams[0].signal.aborted, false);
  assert.deepEqual(releases(), []);

  advanceTo(16000); // The ten seconds run from sending the renewal, even when its reply was delayed.
  assert.equal(streams[0].signal.aborted, true);
  assert.equal(video.src, undefined);
  assert.deepEqual(releases().map(r => [r.lease_epoch, r.claim_id]), [[2, boot.claim_id]]);
});

test("an acknowledgment with a different claim or grant start cannot postpone expiry or replace media", async () => {
  for (const mismatch of [{ claim_id: crypto.randomUUID() }, { lease_start_epoch: 0 }]) {
    const { app, send, node, streams, requests, network, advanceTo, response, boot } = await stage();
    send(2, "dance_state", { dance: { id: "current" } });
    const video = node("danceLayer").child;
    advanceTo(6000);
    network.heartbeat = () => response({ ...boot, ...mismatch, media_version: 9, dance: null });
    await app.poll();
    assert.equal(video.src, "/dance-video/current");
    assert.equal(streams[0].signal.aborted, false);
    advanceTo(10000);
    assert.equal(streams[0].signal.aborted, true);
    const released = JSON.parse(requests.at(-1).opts.body);
    assert.deepEqual([released.status, released.claim_id], ["released", boot.claim_id]);
  }
});

test("an earlier send cannot shorten a deadline already confirmed by a later renewal", async () => {
  const { app, streams, network, requests, advanceTo, response, boot } = await stage();
  advanceTo(6000);
  network.heartbeat = () => response({ ...boot, media_version: 4 });
  await app.poll(); // Acknowledged through 16 s.
  const request = JSON.parse(requests.at(-1).opts.body);
  advanceTo(9500);
  assert.equal(app.acceptHeartbeat({ ...boot, media_version: 3 }, request, 2000), false);
  advanceTo(12001); // The acknowledgment for the send at 2 s only covered the first 12 s.
  assert.equal(streams[0].signal.aborted, false);
  assert.equal(app.acceptHeartbeat({ ...boot, media_version: 3 }, request, 2000), false);
  assert.equal(streams[0].signal.aborted, false);
  advanceTo(16000);
  assert.equal(streams[0].signal.aborted, true);
});

test("manual song and BGM unlock start inside the click and share codec fallback with repeated snapshots", async () => {
  for (const type of ["song", "bgm"]) {
    for (const fails of [false, true]) {
      const { send, node, network, requests, response } = await stage();
      const audio = node(type + "Audio"), button = node("resume");
      const retry = Promise.withResolvers(), wav = Promise.withResolvers(), decoded = Promise.withResolvers();
      network.audio = url => url.endsWith("/wav") ? wav.promise : response({});
      let plays = 0;
      audio.play = () => {
        plays++;
        if (plays === 1) return Promise.reject(error("NotAllowedError"));
        if (plays === 2) return retry.promise;
        return decoded.promise.then(() => { audio.paused = false; });
      };
      const sync = v => type === "song" ? send(v, "song_play", msg("track")) :
        send(v, "bgm_state", { bgm: { ...bgm("track", 2), online: false } });
      sync(2);
      await turn();
      assert.equal(button.hidden, false);
      const nativeEnded = audio.onended;
      const click = button.onclick();
      assert.equal(plays, 2, "play() must run before the click handler yields");
      sync(3);
      sync(4);
      await turn();
      assert.equal(plays, 2);
      retry.reject(error("NotSupportedError"));
      await turn();
      sync(5);
      assert.equal(requests.filter(r => r.url.endsWith("/wav")).length, 1);
      wav.resolve(response({}));
      await turn();
      assert.equal(plays, 3);
      nativeEnded();
      sync(6);
      assert.equal(plays, 3);
      if (fails) decoded.reject(error("NotSupportedError"));
      else decoded.resolve();
      await click;
      assert.equal(button.hidden, true);
      assert.equal(requests.filter(r => r.url.endsWith("/next")).length, 0);
      if (fails) {
        sync(7);
        await turn();
        assert.equal(plays, 3, "a terminal WAV error stays settled");
      } else {
        assert.equal(audio.paused, false);
        if (type === "song") {
          send(7, "song_play", msg("track", "play", { elapsed_ms: 6000 }));
          assert.equal(audio.currentTime, 6, "the WAV playback must remain current");
        }
      }
    }
  }
});
