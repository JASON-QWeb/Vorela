import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { studioDocument } from "./helpers/studio-document.mjs";

const turn = () => new Promise(resolve => setImmediate(resolve));

function installDesk(t) {
  const document = studioDocument(), el = document.getElementById;
  for (const [key, value] of Object.entries({ document, location: { hash: "" },
    localStorage: { getItem: () => null }, sessionStorage: { getItem: () => "token" }, Option: class {} })) {
    const old = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => old ? Object.defineProperty(globalThis, key, old) : delete globalThis[key]);
  }
  const clicks = {};
  for (const id of ["startModel", "stopModel"]) {
    const button = el(id);
    button.addEventListener = (name, handler) => {
      if (name === "click") clicks[id] = () => handler({ currentTarget: button, preventDefault() {} });
    };
  }
  return { document, el, clicks };
}

async function checkDeskEntry({ document, model, voice, tick, counts }) {
  const el = document.getElementById;
  const [desk, config] = document.querySelectorAll(".tab");
  config.onclick();
  await turn();
  // Both endpoints change after Settings last observed Ready.
  Object.assign(model, { message: "未启动", ready: false, managed: false });
  Object.assign(voice, { message: "未启动", ready: false });
  const beforeEntry = counts();
  desk.onclick();
  await turn();
  assert.equal(el("deskVoiceState").textContent, "本机语音 · 未就绪");
  assert.equal(el("deskModelState").textContent, "本机对话 · 未就绪");
  assert.equal(el("stopModel").disabled, true);
  desk.onclick();
  for (let i = 0; i < 7; i++) await tick();
  assert.deepEqual(counts(), beforeEntry.map(n => n + 1));
}

function serveModels(t) {
  const model = { message: "未启动", ready: false, starting: false, managed: false };
  const voice = { message: "已就绪", ready: true, starting: false, managed: false };
  const api = { model, voice, requests: [], deskPolls: 0, voiceChecks: 0, slowCheck: null, failCheck: false };
  const settings = { llm_endpoint: "http://localhost:19847/v1", tts_mode: "mlx",
    tts_endpoint: "http://127.0.0.1:19849/v1/audio/speech" };
  t.mock.method(globalThis, "fetch", async (path, { method } = {}) => {
    if (path instanceof URL) return new Response(await readFile(path));
    if (path === "/api/config") return Response.json({ settings, keys: {} });
    if (path === "/api/status") {
      api.deskPolls++;
      return Response.json({ phase: "idle", events: [], metrics: {}, bgm_requests: [] });
    }
    if (["/api/tracks", "/api/dances", "/api/bgm"].includes(path)) return Response.json([]);
    if (path === "/api/voice") {
      api.voiceChecks++;
      return Response.json(voice);
    }
    if (path !== "/api/model") return Response.json({});
    api.requests.push(method);
    if (method === "POST") Object.assign(model, { message: "启动中", starting: true, managed: true });
    if (method === "DELETE") Object.assign(model, { message: "未启动", ready: false, managed: false });
    if (method === "GET" && api.failCheck) {
      api.failCheck = false;
      return Response.json({ error: "temporarily unavailable" }, { status: 503 });
    }
    const response = Response.json(model);
    if (method === "GET" && api.slowCheck) await api.slowCheck.promise;
    return response;
  });
  return api;
}

test("the desk follows a Settings launch through failed checks, backgrounding and readiness", async t => {
  const { document, el, clicks } = installDesk(t);
  const api = serveModels(t), { model, voice, requests } = api;
  let tick;
  t.mock.method(globalThis, "setInterval", run => { tick = run; return 1; });
  t.mock.method(globalThis, "setTimeout", () => 1);
  await import("../web/studio.js");
  await turn();
  assert.equal(el("deskVoiceState").textContent, "本机语音 · 已就绪");
  assert.equal(el("stopVoice").disabled, true);
  assert.equal(el("deskModelState").hidden, false);

  const [desk, config] = document.querySelectorAll(".tab");
  config.onclick();
  await turn();
  api.failCheck = true;
  await clicks.startModel();
  assert.equal(el("deskModelState").textContent, "本机对话 · 状态未知");
  api.slowCheck = Promise.withResolvers();
  const before = api.deskPolls, checks = requests.length;
  desk.onclick();
  await tick();
  await tick();
  assert.equal(api.deskPolls, before + 2);
  assert.equal(requests.length, checks + 1);
  api.slowCheck.resolve();
  api.slowCheck = null;
  await turn();
  assert.equal(el("deskModelState").textContent, "本机对话 · 启动中");
  assert.equal(el("stopModel").disabled, false);
  api.failCheck = true;
  await tick();
  await turn();
  assert.equal(el("deskModelState").textContent, "本机对话 · 状态未知");
  document.visibility(true);
  const backgroundCount = requests.length;
  await tick();
  assert.equal(requests.length, backgroundCount);
  Object.assign(model, { message: "已就绪", ready: true, starting: false });
  document.visibility(false);
  await turn();
  assert.equal(el("deskModelState").textContent, "本机对话 · 已就绪");
  const readyCount = requests.length;
  for (let i = 0; i < 7; i++) await tick();
  assert.equal(requests.length, readyCount);
  await t.test("entering Desk refreshes ready services once", () =>
    checkDeskEntry({ document, model, voice, tick, counts: () => [requests.length, api.voiceChecks] }));

  const stale = api.slowCheck = Promise.withResolvers();
  config.onclick();
  document.visibility(true);
  desk.onclick();
  api.slowCheck = null;
  Object.assign(model, { message: "已就绪", ready: true, managed: false });
  document.visibility(false);
  await turn();
  assert.equal(el("deskModelState").textContent, "本机对话 · 已就绪");
  assert.equal(el("stopModel").disabled, true);
  stale.resolve();
  await turn();
  assert.equal(el("deskModelState").textContent, "本机对话 · 已就绪");
  Object.assign(model, { managed: true });
  config.onclick();
  await turn();
  assert.equal(el("stopModel").disabled, false);
  await clicks.stopModel();
  assert.deepEqual(requests.slice(-2), ["DELETE", "GET"]);
  assert.equal(el("stopModel").disabled, true);
  assert.equal(el("deskModelState").textContent, "本机对话 · 未就绪");
});
