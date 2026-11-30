import assert from "node:assert/strict";
import test from "node:test";
import { liveAudioSaver } from "../web/live-audio.js";
import { readFile } from "node:fs/promises";
import vm from "node:vm";

const turn = () => new Promise(resolve => setImmediate(resolve));
const deskHtml = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
const settingsHtml = await readFile(new URL("../web/settings.html", import.meta.url), "utf8");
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

test("re-toggling during a 503 backoff shares the three attempts with the queued debounce", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const failure = Object.assign(new Error("Unavailable"), { status: 503 });
  const writes = [], errors = [];
  let offline = true, audioWrites = 0;
  const audio = liveAudioSaver({
    async write(patch, path) {
      if (path === "/api/audio-live") { audioWrites++; return; }
      assert.equal(path, "/api/live-controls");
      writes.push({ ...patch });
      if (offline) throw failure;
    },
    syncForm() {}, unsaved: error => errors.push(error),
  });
  async function tick(ms) {
    t.mock.timers.tick(ms);
    await turn();
  }
  audio.push({ auto_sing: false });
  await tick(180);
  assert.deepEqual(writes, [{ auto_sing: false }]);
  audio.push({ auto_sing: true, bgm_volume: 19 });
  await tick(180); // the second debounce queues behind the first backoff
  await tick(70);
  await tick(500);
  await tick(250);
  await tick(500);
  assert.deepEqual(writes, [{ auto_sing: false }, { auto_sing: true }, { auto_sing: true }]);
  assert.equal(audioWrites, 1);
  assert.equal(errors.at(-1), failure);
  assert.deepEqual(audio.overlay()(), { auto_sing: true });

  offline = false;
  await audio.flush();
  assert.equal(writes.length, 4);
  assert.deepEqual(writes.at(-1), { auto_sing: true });
  assert.deepEqual(audio.overlay()(), {});
  assert.equal(errors.at(-1), null);
});

test("a form save waits for the live write and a later slider edit survives its reload", async () => {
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

test("a queued form cannot replay a live field superseded by an acknowledged retry", async () => {
  const first = Promise.withResolvers(), writes = [];
  const { audio } = mixer(async patch => {
    writes.push(patch);
    if (writes.length === 1) await first.promise;
  });
  audio.push({ auto_sing: true });
  const flushing = audio.flush();
  await turn();
  const saving = audio.saveSettings({ max_minutes: 10, auto_sing: true }, async patch => writes.push(patch));
  audio.push({ auto_sing: false });
  first.reject(new Error("Retry"));
  await flushing;
  await saving;
  await audio.flush();
  assert.deepEqual(writes, [{ auto_sing: true }, { auto_sing: false }, { max_minutes: 10 }]);
});

test("a non-retryable HTTP rejection remains unsaved without automatic retries", async () => {
  const { audio, delays, errors } = mixer(async () => { throw Object.assign(new Error("Invalid setting"), { status: 400 }); });
  audio.push({ bgm_volume: 25 });
  await audio.flush();
  assert.deepEqual(delays, []);
  assert.equal(errors.at(-1).status, 400);
  assert.deepEqual(audio.overlay()(), { bgm_volume: 25 });
});

async function settingsPage(settings = { song_volume: 95, song_sync_offset_ms: 800, bgm_volume: 25, max_minutes: 60 },
  metadata = {}, initialLoad = true) {
  const nodes = new Map(), writes = [];
  const field = () => ({
    value: "", type: "number", dataset: {}, validity: { valid: true }, classList: { toggle() {} },
    append() {}, replaceChildren() {}, setAttribute(key, value) { this[key] = value; }, removeAttribute() {},
    addEventListener(name, fn) { this[name] = fn; }, reportValidity: () => true,
  });
  function node(id) {
    if (!nodes.has(id)) nodes.set(id, Object.assign(field(), { name: id }));
    return nodes.get(id);
  }
  const fields = new Map();
  for (const [, name] of settingsHtml.matchAll(/\bname="([^"]+)"/g)) {
    fields.set(name, Object.assign(node(name), { name }));
  }
  node("settings").elements = { namedItem: name => fields.get(name) ?? null };
  const controls = {};
  for (const [, key] of deskHtml.matchAll(/data-live-control="([^"]+)"/g)) {
    const button = field();
    button.dataset.liveControl = key;
    controls[key] = button;
    Object.assign(node(key), { name: key, type: "checkbox" });
  }
  Object.assign(node("audience_mode"), { name: "audience_mode", type: "select-one" });
  const transcript = node("reference_text");
  transcript.type = "textarea";
  let transcriptValue = "";
  Object.defineProperty(transcript, "value", {
    get: () => transcriptValue,
    set: value => { transcriptValue = String(value).replace(/\r\n?/g, "\n"); },
  });
  const network = { get: () => ({ ...metadata, settings: { ...settings }, keys: {} }), patch: () => ({}) };
  const ctx = vm.createContext({
    document: { getElementById: node, querySelectorAll: selector => selector === "[data-live-control]" ? Object.values(controls) : [], createElement: field },
    location: { hash: "" }, sessionStorage: { getItem() {} }, liveAudioSaver,
    t: s => s, tr: s => s, Headers, AbortSignal, setTimeout: () => 0, clearTimeout() {},
    fetch: async (url, options) => {
      const body = options.body && JSON.parse(options.body);
      let result = {};
      if (url === "/api/audio-live" || url === "/api/live-controls") {
        result = await network.patch(body, url);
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
    "\n;({ pushLiveAudio, setupConfig, loadConfig, readLiveControls, acceptDeskBoot, flush: liveAudio.flush, settings: () => configuration.settings })", ctx);
  const desk = await readFile(new URL("../web/studio-controls.js", import.meta.url), "utf8");
  const paint = vm.runInContext(desk.replace(/^import .*;$/gm, "").replace(/^export /gm, "") + "\nsetupDeskControls()", ctx);
  api.setupConfig(paint, paint);
  if (initialLoad) await api.loadConfig();
  const save = () => node("save").click({ preventDefault() {}, currentTarget: node("save") });
  return { api, node, controls, network, save, writes };
}

test("before the first full read, each partial status versions only the fields it actually carries", async () => {
  const boot = "first", revision = seq => ({ boot, seq });
  const cfg = { auto_thank_gifts: true, auto_sing: false, max_minutes: 8, revision: revision(4) };
  const { api, network } = await settingsPage(cfg, { boot_id: boot }, false);
  const snapshot = network.get(), held = Promise.withResolvers();
  network.get = () => held.promise;
  const loading = api.loadConfig();
  assert.ok(api.acceptDeskBoot(undefined, boot));
  const poll = (seq, fields) => api.readLiveControls()({ live_controls: fields, settings_revision: revision(seq) });
  poll(6, { auto_thank_gifts: false });
  poll(7, { auto_welcome: true });
  held.resolve(snapshot);
  await loading;
  const values = () => ["auto_thank_gifts", "auto_welcome", "auto_sing", "max_minutes"].map(key => api.settings()[key]);
  assert.deepEqual(values(), [false, true, false, 8]);
  poll(5, { auto_thank_gifts: true, auto_welcome: false, auto_sing: true });
  assert.deepEqual(values(), [false, true, true, 8]);
  poll(8, { auto_thank_gifts: true, auto_welcome: false });
  assert.deepEqual(values(), [true, false, true, 8]);
});

test("a read started during a write uses the later saved rule in either response order", async () => {
  const boot = "first", revision = seq => ({ boot, seq });
  for (const freshConfig of [false, true]) {
    const cfg = { auto_thank_gifts: false, revision: revision(1) };
    const { api, network } = await settingsPage(cfg, { boot_id: boot });
    api.pushLiveAudio({ auto_thank_gifts: true });
    const held = Promise.withResolvers(), snapshot = network.get();
    network.get = () => held.promise;
    const loading = api.loadConfig();
    await api.flush();
    api.readLiveControls()({ live_controls: { auto_thank_gifts: freshConfig }, settings_revision: revision(freshConfig ? 2 : 3) });
    if (freshConfig) snapshot.settings.revision = revision(3);
    held.resolve(snapshot);
    await loading;
    assert.equal(api.settings().auto_thank_gifts, false, freshConfig ? "newer config" : "newer poll");
  }
});

test("a restarted desk accepts lower revisions and still handles status without a revision", async () => {
  const first = "previous", next = "restarted";
  const cfg = { auto_thank_gifts: false, auto_sing: false, revision: { boot: first, seq: 40 } };
  const metadata = { boot_id: first };
  const { api, network } = await settingsPage(cfg, metadata);
  api.pushLiveAudio({ auto_thank_gifts: true });
  const get = network.get, prior = get(), held = Promise.withResolvers();
  network.get = () => held.promise;
  const loading = api.loadConfig();
  const poll = api.readLiveControls();
  await api.flush(); // This edit was acknowledged by the previous instance.
  api.pushLiveAudio({ auto_sing: true }); // This edit is still pending.
  assert.ok(api.acceptDeskBoot(first, next));
  poll({ live_controls: { auto_thank_gifts: false, auto_sing: false }, settings_revision: { boot: next, seq: 1 } });
  assert.equal(api.settings().auto_thank_gifts, false);
  assert.equal(api.settings().auto_sing, true);
  metadata.boot_id = next;
  cfg.revision = { boot: next, seq: 0 };
  network.get = get;
  held.resolve(prior);
  await loading;
  assert.equal(api.settings().revision.boot, next);
  assert.equal(api.settings().auto_thank_gifts, false);

  const unversioned = api.readLiveControls();
  cfg.revision = { boot: next, seq: 2 };
  await api.loadConfig();
  unversioned({ live_controls: { auto_thank_gifts: false } });
  assert.equal(api.settings().auto_thank_gifts, true);
  api.readLiveControls()({ live_controls: { auto_thank_gifts: false } });
  assert.equal(api.settings().auto_thank_gifts, false);
});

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

test("captions and live rules sync in the same desk and an older window saves only its edited fields", async () => {
  const settings = { audience_mode: "review", auto_sing: true, auto_thank_gifts: true, auto_welcome: true,
    welcome_joins: true, song_requests: false, subtitles: false, max_minutes: 30 };
  const host = await settingsPage(settings), older = await settingsPage(settings);
  const routes = [];
  host.network.patch = (patch, path) => routes.push({ path, patch });
  for (const key of ["subtitles", "auto_thank_gifts", "auto_sing", "song_requests", "auto_welcome", "welcome_joins"]) {
    const button = host.controls[key], on = !settings[key];
    button.onclick();
    assert.equal(host.node(key).checked, on);
    assert.equal(button["aria-pressed"], String(on));
  }
  const mode = host.node("liveAudienceMode");
  mode.value = "reply";
  mode.onchange();
  assert.equal(host.node("audience_mode").value, "reply");
  host.node("audience_mode").value = "read";
  host.node("settings").change({ target: host.node("audience_mode") });
  assert.equal(mode.value, "read");
  await host.save();
  assert.deepEqual(host.writes, [], "live-only Save uses the routes available during a session");
  assert.deepEqual(routes, [{ path: "/api/live-controls", patch: { subtitles: true } }, { path: "/api/live-controls", patch: {
    auto_thank_gifts: false, auto_sing: false, song_requests: true, auto_welcome: false, welcome_joins: false, audience_mode: "read",
  } }]);

  older.node("max_minutes").value = "75";
  await older.save();
  assert.deepEqual(older.writes, [{ max_minutes: 75 }]);
  assert.equal(older.node("liveAudienceMode").value, "read");
  assert.equal(older.controls.auto_thank_gifts["aria-pressed"], "false");
  assert.equal(older.controls.subtitles["aria-pressed"], "true");
});

test("a stale settings tab omits an untouched transcript normalized by its textarea", async () => {
  const revision = { boot: "test-instance", seq: 1 };
  const settings = { reference_text: "First line\r\nSecond line", max_minutes: 30, revision };
  const metadata = { subtitle_revision: revision };
  const host = await settingsPage(settings, metadata), older = await settingsPage(settings, metadata);
  assert.equal(older.node("reference_text").value, "First line\nSecond line");
  host.node("reference_text").value = "Updated transcript";
  await host.save();
  assert.deepEqual(host.writes, [{ reference_text: "Updated transcript" }]);
  settings.revision = { ...revision, seq: 2 };

  older.node("max_minutes").value = "75";
  await older.save();
  assert.deepEqual(older.writes, [{ max_minutes: 75 }]);
  assert.equal(settings.reference_text, "Updated transcript");
  assert.equal(older.node("reference_text").value, settings.reference_text);
  assert.deepEqual(older.api.settings().revision, settings.revision);
});

test("a rejected automation edit stays unsaved while the audio route succeeds", async () => {
  const rejection = Object.assign(Error("Invalid mode"), { status: 422 });
  const calls = [];
  const { audio, errors } = mixer(async (patch, path) => {
    calls.push({ path, patch });
    if (patch.audience_mode === "invalid") throw rejection;
  });
  audio.push({ audience_mode: "invalid", auto_welcome: false, bgm_volume: 15 });
  await audio.flush();
  assert.deepEqual(calls.map(call => call.path), ["/api/live-controls", "/api/audio-live"]);
  assert.deepEqual(audio.overlay()(), { audience_mode: "invalid", auto_welcome: false });
  assert.equal(errors.at(-1), rejection);
  audio.push({ audience_mode: "reply" });
  await audio.flush();
  assert.deepEqual(calls.at(-1), { path: "/api/live-controls", patch: { audience_mode: "reply", auto_welcome: false } });
  assert.deepEqual(audio.overlay()(), {});
  assert.equal(errors.at(-1), null);
});
