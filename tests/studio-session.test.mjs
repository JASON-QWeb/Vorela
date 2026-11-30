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
  for (const id of ["limitClock", "deskAudienceState", "douyinState"]) {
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
  const state = { phase: "idle", started: 0, events: [], metrics: {}, bgm_requests: [],
    boot_id: "first", douyin_generation: 1, collector_platform: "douyin", collector_room_configured: true };
  const settings = { avatar_id: "avatar", max_minutes: 7, estimate_cny_per_minute: 2.5,
    live_platform: "douyin", douyin_room: "123" };
  const config = { settings, boot_id: "first", douyin_generation: 1, keys: { vidu: true, youtube: true } };
  const starts = [];
  t.mock.method(globalThis, "setInterval", run => { tick = run; return 1; });
  t.mock.method(globalThis, "setTimeout", () => 1);
  t.mock.method(globalThis, "fetch", async (path, opts) => {
    if (path instanceof URL) return new Response(await readFile(path));
    if (path === "/api/config") return Response.json(config);
    if (path === "/api/status") return Response.json(state);
    if (["/api/tracks", "/api/dances", "/api/bgm"].includes(path)) return Response.json([]);
    if (path === "/api/start") starts.push(JSON.parse(opts.body));
    return Response.json({ message: "" });
  });
  return { state, config, starts, tick: () => tick() };
}

async function checkCollector(el, state, config, tick) {
  const { loadConfig } = await import("../web/settings.js");
  const chip = el("deskAudienceState"), banner = el("douyinState"), settings = config.settings;
  assert.equal(chip.classList.contains("is-live"), true);
  // Saving a different room repaints the last poll before the watcher can report on that room.
  settings.douyin_room = "456";
  config.douyin_generation++;
  await loadConfig();
  assert.equal(chip.textContent, "抖音弹幕 · 等待接入");
  assert.equal(chip.classList.contains("is-live"), false);
  assert.equal(banner.textContent, "");
  assert.equal(banner.classList.contains("is-ready"), false);
  settings.douyin_room = "";
  config.douyin_generation++;
  await loadConfig();
  assert.equal(chip.textContent, "抖音弹幕 · 未设直播间");
  // A later poll also reports a change saved in a different desk, without reloading this form.
  Object.assign(state, { douyin_generation: config.douyin_generation + 1,
    collector_platform: "douyin", collector_room_configured: true, douyin: "直播间正在直播，弹幕已接入" });
  await tick();
  assert.equal(chip.classList.contains("is-live"), true);
  Object.assign(state, { douyin_generation: state.douyin_generation + 1,
    collector_room_configured: false, douyin: "" });
  await tick();
  assert.equal(chip.textContent, "抖音弹幕 · 未设直播间");
  assert.equal(chip.classList.contains("is-live"), false);
  settings.live_platform = "youtube";
  settings.youtube_video = "dQw4w9WgXcQ";
  Object.assign(state, { boot_id: "restart", douyin_generation: 0, youtube_generation: 0,
    collector_platform: "youtube", collector_room_configured: true });
  await tick();
  assert.equal(chip.textContent, "YouTube 弹幕 · 等待接入");
  assert.equal(chip.classList.contains("is-live"), false);
  Object.assign(state, { phase: "live", input: "YouTube 已连接" });
  await tick();
  assert.equal(chip.classList.contains("is-live"), true);
  Object.assign(config, { boot_id: state.boot_id, douyin_generation: 0, youtube_generation: 0 });
  for (const [video, label] of [
    ["abcdefghijk", "等待接入"], ["", "未设视频"], ["dQw4w9WgXcQ", "等待接入"],
  ]) {
    settings.youtube_video = video;
    config.youtube_generation++;
    await loadConfig();
    assert.equal(chip.textContent, "YouTube 弹幕 · " + label);
    assert.equal(chip.classList.contains("is-live"), false);
    await tick(); // A response sampled before the save can still arrive.
    assert.equal(chip.textContent, "YouTube 弹幕 · " + label);
    assert.equal(chip.classList.contains("is-live"), false);
  }
  state.youtube_generation = config.youtube_generation;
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

async function checkConfirmation(el, start, config, starts) {
  config.settings.estimate_cny_per_minute = 3;
  const cancelled = start();
  await turn();
  assert.match(el("confirmDesc").textContent, /7 分钟.*¥3\/分钟.*约 ¥21\.00/);
  el("no").onclick();
  await cancelled;
  assert.equal(starts.length, 0);
  const confirmed = start();
  await turn();
  config.settings.max_minutes = 30;
  config.settings.estimate_cny_per_minute = 4;
  el("yes").onclick();
  await confirmed;
  assert.deepEqual(starts, [{ keep_events: false,
    confirmed_terms: { max_minutes: 7, estimate_cny_per_minute: 3 } }]);
}

test("the desk uses the session deadline and rate, and reserves cloud billing for the settlement", async t => {
  let now = Date.UTC(2026, 0, 1, 12);
  t.mock.method(Date, "now", () => now);
  const { el, start } = installDesk(t);
  const { state, config, starts, tick } = mockServer(t);
  await import("../web/studio.js");
  await turn();
  assert.equal(el("limitClock").hidden, true);
  assert.equal(el("estimateRow").hidden, true);
  await checkConfirmation(el, start, config, starts);

  Object.assign(state, { phase: "live", started: now - 120_000,
    limit_at: now + 120_000, remaining_ms: 120_000, elapsed_ms: 120_000,
    estimate_cny_per_minute: 2.25, douyin: "「主播」正在直播，弹幕已接入" });
  const expectedDeadline = "自动结束时间 " + new Intl.DateTimeFormat("zh-CN", {
    hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false,
  }).format(state.limit_at);
  now += 3_600_000;
  await tick();
  assert.equal(el("limitClock").hidden, false);
  assert.equal(el("limitClock").classList.contains("is-warn"), false);
  assert.equal(el("limitTime").textContent, "剩余 02:00");
  assert.equal(el("limitClock").title, expectedDeadline);
  assert.equal(el("estimateRow").hidden, false);
  assert.equal(el("estimatedSpend").textContent, "约 ¥4.50");
  assert.equal(el("bill").textContent, "—");
  assert.equal(el("deskAudienceState").classList.contains("is-live"), true);

  now += 7_200_000;
  state.remaining_ms--;
  state.elapsed_ms++;
  await tick();
  assert.equal(el("limitWarning").textContent, "不足 2 分钟");
  assert.equal(el("limitClock").title, expectedDeadline);
  assert.equal(el("limitClock").classList.contains("is-warn"), true);
  now -= 4 * 3_600_000;
  state.remaining_ms -= 999;
  state.elapsed_ms += 999;
  state.phase = "reconnecting";
  await tick();
  assert.equal(el("limitTime").textContent, "剩余 01:59");
  assert.equal(el("limitClock").title, expectedDeadline);
  assert.equal(el("estimatedSpend").textContent, "约 ¥4.54");
  assert.equal(el("clock").textContent, "00:02:01");
  state.remaining_ms = 0;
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
  state.metrics.billed_seconds = Number("18446744073709551615");
  state.metrics.billed_seconds_exact = "18446744073709551615";
  await tick();
  assert.equal(el("bill").textContent, "18446744073709551615 秒");
  state.metrics.credits = 0;
  await tick();
  assert.equal(el("bill").textContent, "0 积分");

  await t.test("collector badges follow the selected input and its observed connection",
    () => checkCollector(el, state, config, tick));
});
