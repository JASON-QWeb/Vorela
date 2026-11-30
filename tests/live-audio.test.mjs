import assert from "node:assert/strict";
import test from "node:test";
import { liveAudioSaver } from "../web/live-audio.js";
import { readFile } from "node:fs/promises";
import vm from "node:vm";

const turn = () => new Promise(resolve => setImmediate(resolve));
function mixer(write) {
  const form = {}, errors = [], delays = [];
  const audio = liveAudioSaver({ write, syncForm: patch => Object.assign(form, patch),
    unsaved: e => errors.push(e), delay: async ms => { delays.push(ms); } });
  return { audio, form, errors, delays };
}

test("debounced fields merge, newer edits win during retry, and writes are ordered", async () => {
  const fail = Promise.withResolvers(), started = Promise.withResolvers(), writes = [];
  const { audio, form, errors, delays } = mixer(async patch => {
    writes.push({ ...patch });
    if (writes.length === 1) { started.resolve(); await fail.promise; }
  });
  audio.push({ song_volume: 28 });
  audio.push({ song_sync_offset_ms: 1050 });
  const flush = audio.flush();
  await started.promise;
  audio.push({ song_volume: 45, bgm_volume: 18 });
  fail.reject(new TypeError("Network lost"));
  await flush;
  await audio.flush();
  assert.deepEqual(writes, [{ song_volume: 28, song_sync_offset_ms: 1050 }, form]);
  assert.deepEqual(form, { song_volume: 45, song_sync_offset_ms: 1050, bgm_volume: 18 });
  assert.deepEqual(delays, [250]);
  assert.deepEqual(errors, [null]);
});

test("retry budget is bounded, an unsaved patch remains visible and the next full save persists it", async () => {
  let writes = 0;
  const { audio, form, errors, delays } = mixer(async () => { writes++; throw new Error("Offline"); });
  audio.push({ bgm_volume: 19 });
  await audio.flush();
  assert.equal(writes, 3);
  assert.deepEqual(delays, [250, 500]);
  assert.equal(errors.at(-1).message, "Offline");
  const staleGet = audio.overlay();
  assert.deepEqual(staleGet(), { bgm_volume: 19 });
  let saved;
  await audio.saveSettings({ ...form, max_minutes: 90 }, async body => { saved = body; });
  assert.deepEqual(saved, { bgm_volume: 19, max_minutes: 90 });
  assert.equal(errors.at(-1), null);
  assert.deepEqual(audio.overlay()(), {});
});

test("a full save waits for the live write and a slider edit during the PUT survives its reload", async () => {
  const first = Promise.withResolvers(), put = Promise.withResolvers(), writes = [];
  const { audio, form } = mixer(async patch => { writes.push(patch); if (writes.length === 1) await first.promise; });
  audio.push({ song_volume: 62 });
  const flushing = audio.flush();
  await turn();
  const beforeGet = audio.overlay();
  const saving = audio.saveSettings({ ...form, max_minutes: 100 }, async body => { writes.push(body); await put.promise; });
  audio.push({ song_sync_offset_ms: 1200 });
  await turn();
  assert.equal(writes.length, 1);
  first.resolve();
  await flushing;
  await turn();
  audio.push({ song_volume: 11 });
  put.resolve();
  await saving;
  const lateGet = audio.overlay();
  await audio.flush();
  assert.deepEqual(writes, [
    { song_volume: 62 }, { song_volume: 62, max_minutes: 100, song_sync_offset_ms: 1200 }, { song_volume: 11 },
  ]);
  assert.deepEqual(beforeGet(), { song_volume: 11, song_sync_offset_ms: 1200 });
  assert.deepEqual(lateGet(), { song_volume: 11 });
});

test("a non-retryable HTTP rejection remains unsaved without automatic retries", async () => {
  const { audio, delays, errors } = mixer(async () => { throw Object.assign(new Error("Invalid setting"), { status: 400 }); });
  audio.push({ bgm_volume: 25 });
  await audio.flush();
  assert.deepEqual(delays, []);
  assert.equal(errors.at(-1).status, 400);
  assert.deepEqual(audio.overlay()(), { bgm_volume: 25 });
});

async function settingsPage() {
  const nodes = new Map(), writes = [];
  const field = () => ({
    value: "", type: "number", dataset: {}, classList: { toggle() {} },
    append() {}, replaceChildren() {}, setAttribute() {}, removeAttribute() {},
    addEventListener(name, fn) { this[name] = fn; }, reportValidity: () => true,
  });
  function node(id) {
    if (!nodes.has(id)) nodes.set(id, Object.assign(field(), { name: id }));
    return nodes.get(id);
  }
  node("settings").elements = { namedItem: node };
  let settings = { song_volume: 95, song_sync_offset_ms: 800, bgm_volume: 25, max_minutes: 60 };
  const network = { get: () => ({ settings: { ...settings }, keys: {} }), patch: () => ({}) };
  const ctx = vm.createContext({
    document: { getElementById: node, querySelectorAll: () => [], createElement: field },
    location: { hash: "" }, sessionStorage: { getItem() {} }, liveAudioSaver,
    t: s => s, tr: s => s, Headers, AbortSignal, setTimeout: () => 0, clearTimeout() {},
    fetch: async (url, options) => {
      const body = options.body && JSON.parse(options.body);
      let result = {};
      if (url === "/api/audio-live") {
        result = await network.patch(body);
        Object.assign(settings, body);
      } else if (url === "/api/config" && options.method === "PATCH") {
        writes.push(body);
        Object.assign(settings, body);
      } else if (url === "/api/config") {
        result = await network.get();
      }
      return { ok: true, json: async () => result };
    },
  });
  const source = await readFile(new URL("../web/settings.js", import.meta.url), "utf8");
  const api = vm.runInContext(source.replace(/^import .*;$/gm, "").replace(/^export /gm, "") +
    "\n;({ pushLiveAudio, setupConfig, loadConfig, flush: liveAudio.flush, settings: () => configuration.settings })", ctx);
  api.setupConfig(() => {});
  await api.loadConfig();
  const save = () => node("save").click({ preventDefault() {}, currentTarget: node("save") });
  return { api, node, network, save, writes };
}

test("real settings form merges three live controls when saving a different field before debounce", async () => {
  const { api, node, save, writes } = await settingsPage();
  api.pushLiveAudio({ song_volume: 48 });
  api.pushLiveAudio({ song_sync_offset_ms: 1550, bgm_volume: 31 });
  assert.deepEqual([node("song_volume").value, node("song_sync_offset_ms").value, node("bgm_volume").value], [48, 1550, 31]);
  node("max_minutes").value = "75";
  await save();
  assert.deepEqual(writes, [{ song_volume: 48, song_sync_offset_ms: 1550, bgm_volume: 31, max_minutes: 75 }]);
});

test("loadConfig overlays edits before filling the real form, even when an in-flight PATCH finishes before the GET", async () => {
  const { api, node, network, save, writes } = await settingsPage();
  const acknowledged = Promise.withResolvers(), received = Promise.withResolvers(), stale = Promise.withResolvers();
  network.patch = () => { received.resolve(); return acknowledged.promise; };
  api.pushLiveAudio({ song_volume: 44 });
  const flushing = api.flush();
  await received.promise;
  const get = network.get, old = get();
  network.get = () => stale.promise;
  const loading = api.loadConfig();
  api.pushLiveAudio({ bgm_volume: 16, song_sync_offset_ms: 1470 });
  acknowledged.resolve({});
  await flushing;
  stale.resolve(old);
  await loading;
  const values = { song_volume: 44, bgm_volume: 16, song_sync_offset_ms: 1470 };
  for (const [key, value] of Object.entries(values)) {
    assert.equal(api.settings()[key], value);
    assert.equal(node(key).value, value);
  }
  network.get = get;
  node("max_minutes").value = "71";
  await save();
  assert.deepEqual(writes, [{ bgm_volume: 16, song_sync_offset_ms: 1470, max_minutes: 71 }]);
  for (const [key, value] of Object.entries(values)) assert.equal(api.settings()[key], value);
  assert.equal(node("notice").textContent, "设置已保存");
});
