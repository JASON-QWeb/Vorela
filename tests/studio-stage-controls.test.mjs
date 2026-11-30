import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { studioDocument } from "./helpers/studio-document.mjs";
import { liveAudioSaver } from "../web/live-audio.js";

const turn = () => new Promise(resolve => setImmediate(resolve));
const html = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
const settingsHtml = await readFile(new URL("../web/settings.html", import.meta.url), "utf8");

test("a retry that confirms newer subtitles takes precedence over a queued form save", async () => {
  for (const fields of [{ subtitles: true, action_gap: 7 }, { subtitles: true }]) {
    const first = Promise.withResolvers(), writes = [];
    const saver = liveAudioSaver({
      write: async (patch, path) => {
        writes.push({ path, patch: { ...patch } });
        if (writes.length === 1) await first.promise;
      },
      syncForm() {}, unsaved() {}, delay: async () => {},
    });
    saver.push({ subtitles: true });
    const flushing = saver.flush();
    await turn();
    const saving = saver.saveSettings(fields, async patch => writes.push({ path: "/api/config", patch }));
    saver.push({ subtitles: false });
    first.reject(new TypeError("Network lost"));
    await flushing;
    await saving;
    await saver.flush();
    const expected = [
      { path: "/api/live-controls", patch: { subtitles: true } },
      { path: "/api/live-controls", patch: { subtitles: false } },
    ];
    if ("action_gap" in fields) expected.push({ path: "/api/config", patch: { action_gap: 7 } });
    assert.deepEqual(writes, expected);
  }
});

async function studio(t) {
  const document = studioDocument(), el = document.getElementById;
  const button = document.createElement("button");
  assert.match(html, /<button[^>]+data-live-control="subtitles"[^>]+aria-pressed="false"[^>]+disabled/);
  button.dataset.liveControl = "subtitles";
  button.disabled = true;
  const select = document.querySelectorAll;
  document.querySelectorAll = query => query === "[data-live-control]" ? [button] : select(query);
  for (const name of ["subtitles", "actions", "action_gap", "max_minutes"]) {
    const element = settingsHtml.match(new RegExp('<(input|textarea)\\b[^>]*name="' + name + '"[^>]*>'));
    assert.ok(element, name);
    el(name).name = name;
    el(name).type = element[0].match(/type="([^"]+)"/)?.[1] ?? "textarea";
  }
  for (const [key, value] of Object.entries({
    document, location: { hash: "" }, localStorage: { getItem: () => null },
    sessionStorage: { getItem: () => "token" }, Option: class {},
  })) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true });
    t.after(() => original ? Object.defineProperty(globalThis, key, original) : delete globalThis[key]);
  }
  const cfg = { subtitles: false, actions: [], action_gap: 12, max_minutes: 5 };
  const state = { phase: "idle", metrics: {}, events: [], bgm_requests: [], choreo: false };
  const requests = [], delayed = {}, timers = new Map();
  let poll, index = 0;
  t.mock.method(globalThis, "setInterval", fn => { poll = fn; return 1; });
  t.mock.method(globalThis, "clearTimeout", id => timers.delete(id));
  t.mock.method(globalThis, "setTimeout", (fn, ms) => { timers.set(++index, { fn, ms }); return index; });
  t.mock.method(globalThis, "fetch", async (path, options) => {
    if (path instanceof URL) return new Response(await readFile(path));
    const method = options.method, body = options.body && JSON.parse(options.body);
    requests.push({ path, method, body });
    if (path === "/api/config") {
      if (method === "PATCH") Object.assign(cfg, body);
      return Response.json({ settings: cfg, keys: {} });
    }
    if (path === "/api/live-controls") Object.assign(cfg, body);
    if (path === "/api/choreo") state.choreo = body.on;
    if (path === "/api/status") {
      const response = Response.json({ ...state, choreo_available: !!cfg.actions.length, live_controls: { subtitles: cfg.subtitles } });
      if (delayed.status) await delayed.status.promise;
      return response;
    }
    if (["/api/tracks", "/api/dances", "/api/bgm"].includes(path)) return Response.json([]);
    return Response.json({});
  });
  await import("../web/studio.js");
  await turn();
  const flush = () => [...timers.values()].findLast(timer => timer.ms === 180).fn();
  return { el, button, cfg, state, requests, delayed, flush, poll };
}

test("desk and settings bind live captions, pose reset and the configured action loop", async t => {
  const { el, button, cfg, state, requests, delayed, flush, poll } = await studio(t);
  assert.match(html, /<button[^>]+id="resetPose"[^>]+disabled/);
  assert.match(html, /<button[^>]+id="toggleChoreo"[^>]+aria-pressed="false"[^>]+disabled/);
  assert.match(settingsHtml, /name="action_gap" min="2" max="300" required/);
  assert.equal(el("resetPose").disabled, true);
  assert.equal(el("toggleChoreo").disabled, true);
  assert.equal(button.getAttribute("aria-pressed"), "false");
  assert.equal(el("subtitles").checked, false);
  state.phase = "live";
  await poll();
  assert.equal(el("resetPose").disabled, false);
  assert.equal(el("toggleChoreo").disabled, true);
  assert.ok(el("toggleChoreo").title);
  await el("resetPose").click();
  assert.deepEqual(requests.find(req => req.path === "/api/command").body, { kind: "reset" });

  delayed.status = Promise.withResolvers();
  const oldPoll = poll();
  await button.click();
  assert.equal(el("subtitles").checked, true);
  await flush();
  assert.deepEqual(requests.find(req => req.path === "/api/live-controls").body, { subtitles: true });
  delayed.status.resolve();
  await oldPoll;
  delete delayed.status;
  assert.equal(button.getAttribute("aria-pressed"), "true", "a status request started before the click must not undo it");

  // A second console turns captions off while this form still shows them on.
  state.phase = "ended";
  cfg.subtitles = false;
  el("actions").value = " wave \n\nnod ";
  el("action_gap").value = "4";
  await el("save").click();
  const saved = requests.find(req => req.path === "/api/config" && req.method === "PATCH");
  assert.deepEqual(saved.body, { actions: ["wave", "nod"], action_gap: 4 });
  assert.equal(cfg.subtitles, false);
  assert.equal(el("actions").value, "wave\nnod");
  assert.equal(button.getAttribute("aria-pressed"), "false");
  state.phase = "live";
  el("subtitles").checked = true;
  await el("settings").dispatch("change", { target: el("subtitles") });
  assert.equal(button.getAttribute("aria-pressed"), "true");
  const start = requests.length;
  await el("save").click();
  assert.deepEqual(requests.slice(start).filter(req => req.body), [
    { path: "/api/live-controls", method: "POST", body: { subtitles: true } },
  ], "saving only the live checkbox uses the live-safe endpoint");
  cfg.subtitles = false;
  await poll();
  assert.equal(el("subtitles").checked, false, "a subsequent status poll synchronizes a remote toggle");
  assert.equal(el("toggleChoreo").disabled, false);
  await el("toggleChoreo").click();
  assert.equal(el("toggleChoreo").getAttribute("aria-pressed"), "true");
  await el("toggleChoreo").click();
  assert.equal(el("toggleChoreo").getAttribute("aria-pressed"), "false");
  assert.deepEqual(requests.filter(req => req.path === "/api/choreo").map(req => req.body), [{ on: true }, { on: false }]);
});
