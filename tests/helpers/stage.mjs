import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import vm from "node:vm";
import { songPlayer } from "../../web/stage-song.js";
import { dispatchSnapshot, mediaClock } from "../../web/stage-events.js";

export const turn = () => new Promise(resolve => setImmediate(resolve));
export function element() {
  return {
    hidden: false, paused: true, currentTime: 0, volume: 1, classList: { remove() {}, add() {} },
    load() {}, remove() {}, append(child) { this.child = child; }, querySelector() {}, querySelectorAll() { return []; },
    removeAttribute(key) { delete this[key]; }, replaceChildren() {}, pause() { this.paused = true; },
    async play() { this.paused = false; },
  };
}

const source = await readFile(new URL("../../web/stage.js", import.meta.url), "utf8");
const captionsSource = await readFile(new URL("../../web/stage-captions.js", import.meta.url), "utf8");
const danceSource = await readFile(new URL("../../web/stage-dance.js", import.meta.url), "utf8");
const frameSource = await readFile(new URL("../../web/stage-frame.js", import.meta.url), "utf8");
export function grant(opts, epoch, snapshot = {}) {
  return { boot_id: "boot", media_version: 1, ...snapshot, owner: true, lease_epoch: epoch,
    lease_start_epoch: epoch, claim_id: JSON.parse(opts.body).claim_id };
}
export async function stage(firstHeartbeat, createElement = element) {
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
  return { app, send, node, requests, network, advanceTo, timers, timeouts, listeners, response, boot, streams, check, wallTime, rollBackClock, location: context.location, rtcSdk: context.window.TRTC };
}

export function connectableRtc(sdk) {
  Object.assign(sdk, { EVENT: {}, TYPE: {}, create: () => ({
    on() {}, async enterRoom() {}, async exitRoom() {}, muteRemoteAudio() {}, destroy() {},
  }) });
}
