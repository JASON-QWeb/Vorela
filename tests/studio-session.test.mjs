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
  let tick, configReads = 0;
  const delays = new Map();
  function hold(t, path) {
    const started = Promise.withResolvers(), release = Promise.withResolvers();
    delays.set(path, () => { started.resolve(); return release.promise; });
    t.after(async () => { release.resolve(); await turn(); });
    return { started: started.promise, release: release.resolve };
  }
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
    if (path === "/api/config" || path === "/api/status") {
      if (path === "/api/config") configReads++;
      const response = Response.json(path === "/api/config" ? config : state);
      const delay = delays.get(path);
      delays.delete(path);
      if (delay) await delay();
      return response;
    }
    if (["/api/tracks", "/api/dances", "/api/bgm"].includes(path)) return Response.json([]);
    if (path === "/api/start") starts.push(JSON.parse(opts.body));
    return Response.json({ message: "" });
  });
  return { state, config, starts, tick: () => tick(), hold, configReads: () => configReads };
}

async function connectedVideo(server, boot) {
  const { loadConfig } = await import("../web/settings.js");
  const { config, state } = server;
  Object.assign(config, { boot_id: boot, douyin_generation: 1, youtube_generation: 1 });
  Object.assign(config.settings, { live_platform: "youtube", youtube_video: "dQw4w9WgXcQ" });
  config.keys.youtube = true;
  Object.assign(state, { boot_id: boot, douyin_generation: 1, youtube_generation: 1, phase: "live",
    collector_platform: "youtube", collector_room_configured: true, youtube_key_configured: true, input: "YouTube 已连接" });
  await loadConfig();
  await server.tick();
}

function assertBadge(el, label, ready = false) {
  const chip = el("deskAudienceState");
  assert.equal(chip.textContent, label);
  assert.equal(chip.classList.contains("is-live"), ready);
}

async function checkReorderedSources(t, el, server, pollFirst) {
  const settings = await import("../web/settings.js");
  const { config, state, hold, tick } = server;
  await connectedVideo(server, "order-" + pollFirst);
  assertBadge(el, "YouTube 已连接", true);
  const status = hold(t, "/api/status"), pendingPoll = tick();
  await status.started;
  Object.assign(state, { phase: "ended", input: "" });
  const key = hold(t, "/api/config");
  const row = el("keys").children.map(wrap => wrap.children[1])
    .find(row => row.children[0].id === "key-llm");
  row.children[0].value = "test-key";
  const pendingKey = row.children[1].onclick();
  await key.started;
  const full = hold(t, "/api/config"), pendingFull = settings.loadConfig();
  await full.started;
  for (const video of ["abcdefghijk", "", "dQw4w9WgXcQ"]) {
    config.settings.youtube_video = video;
    config.youtube_generation++;
    await settings.loadConfig();
    assertBadge(el, video ? "YouTube 弹幕 · 等待接入" : "YouTube 弹幕 · 未设视频");
  }
  const replies = [[key, pendingKey], [full, pendingFull], [status, pendingPoll]];
  for (const [gate, pending] of pollFirst ? replies.reverse() : replies) {
    gate.release();
    await pending;
    assert.equal(settings.configuration.youtube_generation, 4);
    assertBadge(el, "YouTube 弹幕 · 等待接入");
  }
  Object.assign(state, { phase: "live", input: "YouTube 已连接", youtube_generation: 4 });
  await tick();
  assertBadge(el, "YouTube 已连接", true);
}

async function checkRestart(t, el, server) {
  const settings = await import("../web/settings.js");
  const { config, state, hold, tick } = server;
  await connectedVideo(server, "before-restart");
  const status = hold(t, "/api/status"), pendingPoll = tick();
  await status.started;
  const full = hold(t, "/api/config"), pendingConfig = settings.loadConfig();
  await full.started;
  Object.assign(config, { boot_id: "after-restart", youtube_generation: 0, douyin_generation: 0 });
  config.settings.youtube_video = "";
  await settings.loadConfig();
  assertBadge(el, "YouTube 弹幕 · 未设视频");
  status.release();
  await pendingPoll;
  assertBadge(el, "YouTube 弹幕 · 未设视频");
  full.release();
  await pendingConfig;
  assert.equal(settings.configuration.boot_id, "after-restart");
  assertBadge(el, "YouTube 弹幕 · 未设视频");
  Object.assign(state, { boot_id: "after-restart", douyin_generation: 0, youtube_generation: 1 });
  await tick();
  assertBadge(el, "YouTube 已连接", true);

  // Status can also be the first response from a new instance.
  const old = hold(t, "/api/config"), loading = settings.loadConfig();
  await old.started;
  Object.assign(config, { boot_id: "poll-first-restart", youtube_generation: 0 });
  config.settings.youtube_video = "abcdefghijk";
  Object.assign(state, { boot_id: config.boot_id, youtube_generation: 0, phase: "live", input: "YouTube 已连接" });
  await tick();
  assertBadge(el, "YouTube 已连接", true);
  old.release();
  await loading;
  assert.equal(settings.configuration.boot_id, config.boot_id);
  assertBadge(el, "YouTube 已连接", true);
}

async function checkRemoteKey(el, server) {
  await connectedVideo(server, "remote-key");
  const reads = server.configReads();
  Object.assign(server.state, { phase: "ended", input: "", youtube_generation: 2, youtube_key_configured: false });
  await server.tick();
  assertBadge(el, "YouTube 弹幕 · 未设密钥");
  Object.assign(server.state, { youtube_generation: 3, youtube_key_configured: true });
  await server.tick();
  assertBadge(el, "YouTube 弹幕 · 等待接入");
  assert.equal(server.configReads(), reads);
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
  const server = mockServer(t), { state, config, starts, tick } = server;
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
  for (const pollFirst of [false, true]) {
    await t.test("late settings, key refresh and status responses preserve the reselected video, poll first " + pollFirst,
      { timeout: 5000 }, sub => checkReorderedSources(sub, el, server, pollFirst));
  }
  await t.test("old instance responses stay retired whether settings or status sees the new instance first",
    { timeout: 5000 }, sub => checkRestart(sub, el, server));
  await t.test("normal polling alone observes another desk's key removal and restoration",
    () => checkRemoteKey(el, server));
});
