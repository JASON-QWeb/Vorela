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

test("the desk follows a Settings launch through failed checks, backgrounding and readiness", async t => {
  const { document, el, clicks } = installDesk(t);
  let tick, slowCheck, failCheck = false, deskPolls = 0;
  const requests = [];
  const model = { message: "未启动", ready: false, starting: false, managed: false };
  const settings = { llm_endpoint: "http://localhost:19847/v1", tts_mode: "mlx",
    tts_endpoint: "http://127.0.0.1:19849/v1/audio/speech" };
  t.mock.method(globalThis, "setInterval", run => { tick = run; return 1; });
  t.mock.method(globalThis, "setTimeout", () => 1);
  t.mock.method(globalThis, "fetch", async (path, { method } = {}) => {
    if (path instanceof URL) return new Response(await readFile(path));
    if (path === "/api/config") return Response.json({ settings, keys: {} });
    if (path === "/api/status") {
      deskPolls++;
      return Response.json({ phase: "idle", events: [], metrics: {}, bgm_requests: [] });
    }
    if (["/api/tracks", "/api/dances", "/api/bgm"].includes(path)) return Response.json([]);
    if (path === "/api/voice") return Response.json({ message: "已就绪", ready: true, starting: false, managed: false });
    if (path !== "/api/model") return Response.json({});
    requests.push(method);
    if (method === "POST") Object.assign(model, { message: "启动中", starting: true, managed: true });
    if (method === "DELETE") Object.assign(model, { message: "未启动", ready: false, managed: false });
    if (method === "GET" && failCheck) {
      failCheck = false;
      return Response.json({ error: "temporarily unavailable" }, { status: 503 });
    }
    if (method === "GET" && slowCheck) await slowCheck.promise;
    return Response.json(model);
  });
  await import("../web/studio.js");
  await turn();
  assert.equal(el("deskVoiceState").textContent, "本机语音 · 已就绪");
  assert.equal(el("stopVoice").disabled, true);
  assert.equal(el("deskModelState").hidden, false);

  const [desk, config] = document.querySelectorAll(".tab");
  config.onclick();
  await turn();
  failCheck = true;
  await clicks.startModel();
  assert.equal(el("deskModelState").textContent, "本机对话 · 状态未知");
  desk.onclick();
  slowCheck = Promise.withResolvers();
  const before = deskPolls, checks = requests.length;
  await tick();
  await tick();
  assert.equal(deskPolls, before + 2);
  assert.equal(requests.length, checks + 1);
  slowCheck.resolve();
  slowCheck = null;
  await turn();
  assert.equal(el("deskModelState").textContent, "本机对话 · 启动中");
  assert.equal(el("stopModel").disabled, false);
  failCheck = true;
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
  await clicks.stopModel();
  assert.deepEqual(requests.slice(-2), ["DELETE", "GET"]);
  assert.equal(el("stopModel").disabled, true);
  assert.equal(el("deskModelState").textContent, "本机对话 · 未就绪");
});
