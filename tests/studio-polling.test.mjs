import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { studioDocument } from "./helpers/studio-document.mjs";
import { monitorFrames } from "../web/studio-monitor.js";

const turn = () => new Promise(resolve => setImmediate(resolve));
const rtcSource = "rtc/claim/live";

function frameResponse(seq, source = rtcSource, blob = async () => new Blob(["frame"])) {
  return { ok: true, status: 200, headers: new Headers({
    "x-monitor-seq": String(seq), "x-monitor-source": source,
  }), blob };
}

function globals(t, values) {
  for (const [key, value] of Object.entries(values)) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true });
    t.after(() => original ? Object.defineProperty(globalThis, key, original) : delete globalThis[key]);
  }
}

function images(t) {
  const loading = [], revoked = [];
  let count = 0;
  globals(t, { Image: class {
    constructor() { loading.push(this); }
    removeAttribute() {}
  } });
  t.mock.method(URL, "createObjectURL", () => "blob:" + ++count);
  t.mock.method(URL, "revokeObjectURL", url => revoked.push(url));
  return { loading, revoked };
}

async function checkMonitorInvalidation({ document, state, tick, loading, signals }) {
  const [desk, settings] = document.querySelectorAll(".tab");
  const poster = document.getElementById("poster");
  desk.onclick();
  state.monitor_seq = 10;
  await tick();
  await turn();
  const hiddenImage = loading.at(-1).onload, hiddenSignal = signals.at(-1);
  document.visibility(true);
  assert.equal(hiddenSignal.aborted, true);
  hiddenImage();
  assert.equal(poster.hidden, true);

  document.visibility(false);
  await turn();
  const oldImage = loading.at(-1).onload, oldSignal = signals.at(-1);
  state.boot_id = "next-boot";
  state.monitor_seq = 1;
  await tick();
  await turn();
  assert.equal(oldSignal.aborted, true);
  oldImage();
  assert.equal(poster.hidden, true);
  const fresh = loading.at(-1);
  settings.onclick();
  assert.equal(signals.at(-1).aborted, false);
  fresh.onload();
  desk.onclick();
  assert.equal(poster.src, fresh.src);
}

async function checkAudienceFeed({ state, tick, node }) {
  const log = node("events"), feed = node("audienceFeed");
  const logPaints = log.paints, feedPaints = feed.paints, firstRow = feed.children[0];
  const append = async event => {
    state.events = [...state.events.map(row => ({ ...row })), event];
    state.events_seq++;
    await tick();
  };

  await append({ at: 2, kind: "动作", text: "wave" });
  assert.equal(log.paints, logPaints + 1);
  assert.equal(feed.paints, feedPaints);
  assert.equal(feed.children[0], firstRow);

  await append({ at: 3, kind: "抖音·礼物", text: "viewer · Rose" });
  assert.equal(feed.paints, feedPaints + 1);
  await append({ at: 4, kind: "抖音·弹幕", text: "hello again" });
  assert.equal(feed.paints, feedPaints + 2);
  state.events = state.events.slice(1); // The bounded log dropped the oldest chat.
  await append({ at: 5, kind: "连线", text: "connected" });
  assert.equal(feed.paints, feedPaints + 3);
  assert.equal(feed.children.length, 2);

  state.boot_id = "audience-restart";
  await tick();
  assert.equal(log.paints, logPaints + 5);
  assert.equal(feed.paints, feedPaints + 4);
  state.events = [];
  state.events_seq++;
  await tick();
  assert.equal(feed.paints, feedPaints + 5);
  assert.equal(feed.children[0].textContent, "等待弹幕或礼物");

  delete state.events_seq;
  await tick();
  const fallbackPaints = log.paints;
  await tick();
  assert.equal(log.paints, fallbackPaints);
  state.events = [{ at: 6, kind: "抖音·弹幕", text: "hello" }];
  await tick();
  assert.equal(log.paints, fallbackPaints + 1);
  assert.equal(feed.paints, feedPaints + 6);
}

test("Studio paints once per events_seq and refreshes visible monitors and settings on demand", async t => {
  const document = studioDocument(), node = document.getElementById;
  globals(t, { document, location: { hash: "" }, localStorage: { getItem: () => null },
    sessionStorage: { getItem: () => "token" }, Option: class {} });
  const { loading } = images(t);
  let tick, slowStatus;
  const calls = [], signals = [], count = path => calls.filter(p => p === path).length;
  const events = [{ at: 1, kind: "room·弹幕", text: "hello" }];
  // The production sequence path must not serialize the event feed at all.
  events.toJSON = () => { throw Error("serialized events"); };
  const state = { phase: "live", boot_id: "boot", events, events_seq: 3, monitor_seq: 1,
    monitor_source: rtcSource, metrics: {}, bgm_requests: [] };
  t.mock.method(globalThis, "setInterval", fn => { tick = fn; return 1; });
  t.mock.method(globalThis, "setTimeout", () => 1);
  t.mock.method(globalThis, "fetch", async (path, options) => {
    if (path instanceof URL) return new Response(await readFile(path));
    calls.push(path);
    if (path === "/api/status") return { ok: true, json: () => slowStatus || { ...state } };
    if (path === "/api/monitor") {
      signals.push(options.signal);
      return frameResponse(state.monitor_seq, state.monitor_source);
    }
    if (path === "/api/config") return Response.json({ settings: {}, keys: {} });
    if (["/api/tracks", "/api/dances", "/api/bgm"].includes(path)) return Response.json([]);
    return Response.json({ message: "" });
  });
  await import("../web/studio.js");
  await turn();
  assert.equal(node("events").paints, 1);
  assert.equal(node("audienceFeed").paints, 1);
  assert.equal(count("/api/monitor"), 1);
  loading[0].onload();
  await tick();
  assert.equal(node("events").paints, 1);
  assert.equal(node("audienceFeed").paints, 1);
  assert.equal(count("/api/monitor"), 1);

  document.visibility(true);
  state.monitor_seq++;
  state.events_seq++;
  await tick();
  assert.equal(count("/api/monitor"), 1);
  assert.equal(node("events").paints, 2);
  const before = count("/api/status");
  const delayed = Promise.withResolvers();
  slowStatus = delayed.promise;
  const oldPoll = tick();
  await turn();
  slowStatus = null;
  document.visibility(false);
  await turn();
  assert.equal(count("/api/status"), before + 2, "foreground refresh also runs during a pending poll");
  assert.equal(count("/api/monitor"), 2);
  delayed.resolve({ ...state, phase: "idle", monitor_seq: 0, events_seq: 0 });
  await oldPoll;
  loading.at(-1).onload();
  assert.equal(node("poster").src, "blob:2");

  state.monitor_seq = 0;
  await tick();
  assert.equal(node("poster").hidden, true);

  document.visibility(true);
  document.querySelectorAll(".tab")[1].onclick();
  const services = ["/api/voice", "/api/model", "/api/obs/stream"];
  const previous = services.map(count);
  for (let i = 0; i < 12; i++) await tick();
  assert.deepEqual(services.map(count), previous);
  document.visibility(false);
  await turn();
  assert.deepEqual(services.map(count), previous.map(n => n + 1));
  await t.test("hidden pages and server restarts cancel stale images while settings allow a pending image to finish",
    () => checkMonitorInvalidation({ document, state, tick, loading, signals }));
  await t.test("system events update the log while audience rows repaint on changes, clearing and server restarts",
    () => checkAudienceFeed({ state, tick, node }));
});

function monitorTest(t, timeoutMs) {
  const { loading, revoked } = images(t);
  const shown = [], requests = [];
  const monitor = monitorFrames((path, { signal }) => {
    assert.equal(path, "/api/monitor");
    const result = Promise.withResolvers();
    requests.push({ ...result, signal });
    return result.promise;
  }, url => shown.push(url), timeoutMs);
  const sync = (seq, phase = "live", dance, source = rtcSource) =>
    monitor.sync({ monitor_seq: seq, monitor_source: source, phase, dance }, true);
  const deliver = (index, seq, source, blob) => requests[index].resolve(frameResponse(seq, source, blob));
  return { loading, revoked, shown, requests, sync, deliver };
}

test("slow monitor downloads and image loads finish, then catch up to the latest reported sequence", async t => {
  const { loading, revoked, shown, requests, sync, deliver } = monitorTest(t);
  let fetch = sync(1);
  deliver(0, 2);
  await fetch;
  loading[0].onload();
  await sync(2);
  assert.equal(requests.length, 1);
  const slow = sync(3);
  await sync(4);
  await sync(5);
  assert.equal(requests[1].signal.aborted, false);
  assert.equal(requests.length, 2);
  deliver(1, 3);
  await slow;
  await sync(6);
  await sync(7);
  assert.equal(requests.length, 2);
  assert.equal(requests[1].signal.aborted, false);
  assert.deepEqual(shown, ["blob:1"]);
  assert.deepEqual(revoked, []);
  loading[1].onload();
  assert.deepEqual(shown, ["blob:1", "blob:2"]);
  assert.deepEqual(revoked, ["blob:1"]);
  assert.equal(requests.length, 3, "load the most recent pending frame immediately");
  deliver(2, 7);
  await turn();
  loading[2].onload();
  await sync(7);
  assert.equal(requests.length, 3);
  assert.equal(shown.at(-1), "blob:3");
  fetch = sync(8);
  deliver(3, 8);
  await fetch;
  loading[3].onerror();
  assert.deepEqual(revoked, ["blob:1", "blob:2", "blob:4"]);
  fetch = sync(8);
  deliver(4, 8);
  await fetch;
  const staleLoad = loading[4].onload;
  await sync(0);
  staleLoad();
  assert.deepEqual(shown, ["blob:1", "blob:2", "blob:3", ""]);
  assert.equal(new Set(revoked).size, 5);
  await sync(6, "ended");
  assert.equal(requests.length, 5);
  fetch = sync(6, "idle", { started: 1 });
  requests[5].resolve(new Response(null, { status: 204, headers: { "x-monitor-source": rtcSource } }));
  await fetch;
  assert.equal(shown.at(-1), "");
});

test("a current headerless 204 clears the poster immediately and follows the newest pending sequence", async t => {
  const { loading, revoked, shown, requests, sync, deliver } = monitorTest(t);
  const first = sync(1);
  deliver(0, 1);
  await first;
  loading[0].onload();
  const pending = sync(2);
  await sync(3);
  requests[1].resolve(new Response(null, { status: 204 }));
  await pending;
  assert.deepEqual(shown, ["blob:1", ""]);
  assert.deepEqual(revoked, ["blob:1"]);
  assert.equal(requests.length, 3);
  deliver(2, 3);
  await turn();
  loading[1].onload();
  assert.deepEqual(shown, ["blob:1", "", "blob:2"]);

  const oldRequest = sync(4);
  const newSource = "rtc/next-claim/live";
  const switched = sync(5, "live", undefined, newSource);
  deliver(4, 5, newSource);
  await switched;
  loading[2].onload();
  requests[3].resolve(new Response(null, { status: 204 }));
  await oldRequest;
  await turn();
  assert.equal(shown.at(-1), "blob:3");
  assert.deepEqual(revoked, ["blob:1", "blob:2"]);
});

for (const phase of ["request", "body", "decode"]) {
  test("a stalled monitor " + phase + " expires and the newest frame is fetched immediately", async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const { loading, revoked, shown, requests, sync, deliver } = monitorTest(t, 50);
    const first = sync(1);
    deliver(0, 1);
    await first;
    loading[0].onload();
    const stalled = sync(2);
    const body = Promise.withResolvers();
    t.mock.timers.tick(20);
    if (phase === "body") deliver(1, 2, rtcSource, () => body.promise);
    if (phase === "decode") deliver(1, 2);
    await turn();
    const lateImage = loading[1]?.onload;
    await sync(3);
    await sync(4);
    t.mock.timers.tick(29);
    assert.equal(requests[1].signal.aborted, false);
    t.mock.timers.tick(1);
    await stalled;
    assert.equal(requests[1].signal.aborted, true);
    assert.equal(requests.length, 3);
    assert.deepEqual(shown, ["blob:1"]);
    assert.deepEqual(revoked, phase === "decode" ? ["blob:2"] : []);
    deliver(2, 4);
    await turn();
    const fresh = loading.at(-1);
    fresh.onload();
    if (phase === "request") deliver(1, 2);
    body.resolve(new Blob(["late"]));
    lateImage?.();
    await turn();
    await sync(4);
    assert.equal(loading.at(-1), fresh);
    assert.deepEqual(shown, ["blob:1", fresh.src]);
    assert.equal(requests.length, 3);
    assert.equal(revoked.at(-1), "blob:1");
  });
}

test("switching dance sources discards delayed decoding and mismatched response bodies", async t => {
  const { loading, revoked, shown, requests, sync, deliver } = monitorTest(t);
  const dance = id => ({ id, started: 1 });
  const first = sync(10, "idle", dance("A"), "dance/claim/A");
  deliver(0, 10, "dance/claim/A");
  await first;
  const lateImage = loading[0].onload;
  const wrong = sync(11, "idle", dance("B"), "dance/claim/B");
  assert.equal(requests[0].signal.aborted, true);
  assert.deepEqual(revoked, ["blob:1"]);
  let bodyReads = 0;
  deliver(1, 11, "dance/claim/A", () => { bodyReads++; return new Blob(["old"]); });
  await wrong;
  assert.equal(bodyReads, 0);
  assert.equal(loading.length, 1);
  const fresh = sync(11, "idle", dance("B"), "dance/claim/B");
  deliver(2, 11, "dance/claim/B");
  await fresh;
  loading[1].onload();
  lateImage();
  assert.deepEqual(shown, ["blob:2"]);
  assert.deepEqual(revoked, ["blob:1"]);
});
