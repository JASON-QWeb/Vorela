import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { studioDocument } from "./helpers/studio-document.mjs";

const turn = () => new Promise(resolve => setImmediate(resolve));

function installDesk(t) {
  const document = studioDocument(), el = document.getElementById;
  for (const [key, value] of Object.entries({
    document, location: { hash: "" }, localStorage: { getItem: () => null },
    sessionStorage: { getItem: () => "test-token" }, Option: class {},
  })) {
    const old = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => old ? Object.defineProperty(globalThis, key, old) : delete globalThis[key]);
  }
  for (const id of ["limitClock", "deskAudienceState"]) {
    const classes = new Set();
    el(id).classList = {
      toggle: (name, on) => on ? classes.add(name) : classes.delete(name),
      contains: name => classes.has(name),
    };
  }
  let clickStart;
  el("start").addEventListener = (_, fn) => {
    clickStart = () => fn({ currentTarget: el("start"), preventDefault() {} });
  };
  const dialog = el("confirm");
  dialog.addEventListener = (_, fn) => { dialog.close = value => { dialog.returnValue = value; fn(); }; };
  dialog.showModal = el("no").focus = () => {};
  return { el, start: () => clickStart() };
}

function mockServer(t) {
  let tick;
  const state = { phase: "idle", started: 0, events: [], metrics: {}, bgm_requests: [] };
  const settings = { avatar_id: "avatar", max_minutes: 7, estimate_cny_per_minute: 2.5,
    live_platform: "douyin", douyin_room: "123" };
  const config = { settings, keys: { vidu: true, youtube: true } };
  t.mock.method(globalThis, "setInterval", run => { tick = run; return 1; });
  t.mock.method(globalThis, "setTimeout", () => 1);
  t.mock.method(globalThis, "fetch", async path => {
    if (path instanceof URL) return new Response(await readFile(path));
    if (path === "/api/config") return Response.json(config);
    if (path === "/api/status") return Response.json(state);
    if (["/api/tracks", "/api/dances", "/api/bgm"].includes(path)) return Response.json([]);
    assert.notEqual(path, "/api/start", "cancelling the confirmation must leave the session idle");
    return Response.json({ message: "" });
  });
  return { state, settings, tick: () => tick() };
}

async function checkCollector(el, state, settings, tick) {
  const { loadConfig } = await import("../web/settings.js");
  settings.live_platform = "youtube";
  settings.youtube_video = "video";
  await loadConfig();
  await tick();
  const chip = el("deskAudienceState");
  assert.equal(chip.textContent, "YouTube 弹幕 · 等待接入");
  assert.equal(chip.classList.contains("is-live"), false);
  Object.assign(state, { phase: "live", input: "YouTube 已连接" });
  await tick();
  assert.equal(chip.classList.contains("is-live"), true);
  state.input = "YouTube 弹幕重连中";
  await tick();
  assert.equal(chip.textContent, "YouTube 弹幕重连中");
  assert.equal(chip.classList.contains("is-live"), false);
  Object.assign(state, { phase: "ended", input: "" });
  await tick();
  assert.equal(chip.textContent, "YouTube 弹幕 · 等待接入");
}

test("the desk uses the session deadline and rate, and reserves cloud billing for the settlement", async t => {
  let now = Date.UTC(2026, 0, 1, 12);
  t.mock.method(Date, "now", () => now);
  const { el, start } = installDesk(t);
  const { state, settings, tick } = mockServer(t);
  await import("../web/studio.js");
  await turn();
  assert.equal(el("limitClock").hidden, true);
  assert.equal(el("estimateRow").hidden, true);
  settings.estimate_cny_per_minute = 3;
  const dialog = start();
  await turn();
  assert.match(el("confirmDesc").textContent, /7 分钟.*约 ¥21\.00/);
  el("no").onclick();
  await dialog;

  Object.assign(state, { phase: "live", started: now - 120_000,
    limit_at: now + 120_000, estimate_cny_per_minute: 2.25, douyin: "「主播」正在直播，弹幕已接入" });
  await tick();
  assert.equal(el("limitClock").hidden, false);
  assert.equal(el("limitClock").classList.contains("is-warn"), false);
  assert.equal(el("limitTime").textContent, "剩余 02:00");
  assert.match(el("limitClock").title, /自动结束时间 \d{2}:\d{2}:\d{2}/);
  assert.equal(el("estimateRow").hidden, false);
  assert.equal(el("estimatedSpend").textContent, "约 ¥4.50");
  assert.equal(el("bill").textContent, "—");
  assert.equal(el("deskAudienceState").classList.contains("is-live"), true);

  now++;
  await tick();
  assert.equal(el("limitWarning").textContent, "不足 2 分钟");
  assert.equal(el("limitClock").classList.contains("is-warn"), true);
  now += 999;
  state.phase = "reconnecting";
  await tick();
  assert.equal(el("limitTime").textContent, "剩余 01:59");
  assert.equal(el("estimatedSpend").textContent, "约 ¥4.54");
  state.limit_at = now;
  await tick();
  assert.equal(el("limitWarning").textContent, "已到连线时限");
  state.phase = "stopping";
  await tick();
  assert.equal(el("limitClock").hidden, true);
  assert.equal(el("estimatedSpend").textContent, "约 ¥4.54");

  Object.assign(state, { phase: "ended", ended: now, limit_at: 0, estimate_cny_per_minute: null });
  await tick();
  assert.equal(el("estimateRow").hidden, true);
  assert.equal(el("bill").textContent, "平台未回传金额");
  state.metrics.billed_seconds = 101;
  await tick();
  assert.equal(el("bill").textContent, "101 秒");
  state.metrics.credits = 0;
  await tick();
  assert.equal(el("bill").textContent, "0 积分");

  await t.test("collector badges follow the selected input and its observed connection",
    () => checkCollector(el, state, settings, tick));
});
