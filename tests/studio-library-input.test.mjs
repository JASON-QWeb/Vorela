import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { studioDocument } from "./helpers/studio-document.mjs";

const turn = () => new Promise(resolve => setImmediate(resolve));
const html = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
const catalogs = [
  { path: "/api/tracks", filter: "trackFilter", select: "tracks", count: "trackCount", preview: "previewTrack",
    remove: "removeTrack", clear: "clearTracks", imports: ["addTrack", "addTrackFolder"] },
  { path: "/api/bgm", filter: "bgmFilter", select: "bgmTracks", count: "bgmCount", preview: "previewBgm",
    remove: "removeBgm", clear: "clearBgm", imports: ["addBgm", "addBgmFolder"] },
];
const tracks = ["Blue Hour", "Night Blue", "Dawn"].map((title, i) => ({ id: String(i + 1), title, duration_ms: 4000 }));

async function desk(t) {
  const doc = studioDocument(), el = doc.getElementById, dialog = el("confirm");
  for (const [key, value] of Object.entries({
    document: doc, location: { hash: "" }, localStorage: { getItem: () => null },
    sessionStorage: { getItem: () => "test-token" }, Option: class {
      constructor(text, value) { Object.assign(this, { text, value }); }
    },
  })) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true });
    t.after(() => original ? Object.defineProperty(globalThis, key, original) : delete globalThis[key]);
  }
  for (const [, mode] of html.matchAll(/data-mode="([^"]+)"/g)) {
    el("modes").append(Object.assign(doc.createElement("button"), { dataset: { mode } }));
  }
  for (const name of ["trackImportErrors", "bgmImportErrors"]) {
    const list = doc.createElement("ul");
    el(name).querySelector = () => list;
  }
  dialog.showModal = () => { dialog.open = true; };
  dialog.close = value => { dialog.returnValue = value; dialog.open = false; return dialog.dispatch("close"); };
  el("audio").play = async () => {};
  let tick;
  t.mock.method(globalThis, "setInterval", fn => { tick = fn; return 1; });
  t.mock.method(globalThis, "setTimeout", () => 1);
  const state = { phase: "live", events: [], metrics: {}, bgm_requests: [], bgm_playing: true, output: "stage" };
  const lists = new Map(catalogs.map(({ path }) => [path, [...tracks]])), delayed = new Map(), calls = [];
  t.mock.method(globalThis, "fetch", async (path, options) => {
    if (path instanceof URL) return new Response(await readFile(path));
    const { method, body } = options;
    calls.push({ path, method, body: typeof body === "string" ? JSON.parse(body) : body });
    if (method === "GET" && lists.has(path)) {
      const pending = delayed.get(path)?.shift();
      if (!pending) return Response.json(lists.get(path));
      pending.started.resolve();
      return Response.json(await pending.result.promise);
    }
    if (method === "DELETE") {
      const folder = path.slice(0, path.lastIndexOf("/")), id = path.slice(folder.length + 1);
      if (lists.has(path)) lists.set(path, []);
      else if (lists.has(folder)) lists.set(folder, lists.get(folder).filter(item => item.id !== id));
    }
    if (path === "/api/config") return Response.json({ settings: {}, keys: {} });
    if (path === "/api/status") return Response.json(state);
    if (path === "/api/dances") return Response.json([]);
    return Response.json({});
  });
  await import("../web/studio.js");
  await turn();
  return { el, state, tick, calls, lists, delayed };
}

async function edit(field, value, event = "input") {
  field.value = value;
  await field.dispatch(event);
}

async function checkCatalog({ el, calls, state, tick }, c) {
  const field = el(c.filter), select = el(c.select), bgm = c.path === "/api/bgm";
  const switches = () => calls.filter(call => call.body?.action === "select").length;
  await edit(select, "2", "change");
  const before = switches();
  await edit(field, " bLuE ");
  assert.equal(el(c.count).textContent, "匹配 2 / 3 首");
  assert.deepEqual(select.options.map(o => o.value), ["1", "2"]);
  assert.equal(select.value, "2");

  await edit(field, "Dawn");
  assert.equal(select.options.at(-1).value, "3");
  if (bgm) assert.equal(select.value, "", "the only result can be explicitly selected to switch BGM");
  else {
    assert.equal(select.value, "3");
    await el("playTrack").click();
    assert.equal(calls.at(-1).path, "/api/tracks/3");
  }
  await edit(field, "absent");
  await tick();
  assert.equal(select.value, "");
  assert.equal(select.options[0].text, "没有匹配曲目");
  assert.equal(el(c.count).textContent, "匹配 0 / 3 首");
  for (const id of [c.preview, c.remove, bgm ? "playBgm" : "playTrack"]) assert.equal(el(id).disabled, true);
  for (const id of [c.clear, "toggleBgm", "nextBgm"]) assert.equal(el(id).disabled, false);
  await edit(field, "");
  assert.equal(select.value, "2");
  assert.equal(el(c.count).textContent, "共 3 首");
  assert.equal(switches(), before, "filtering must not start or switch playback");

  await edit(field, "Dawn");
  await edit(select, "3", "change");
  if (bgm) assert.deepEqual(calls.findLast(c => c.body?.action === "select").body, { action: "select", id: "3" });
  await edit(field, "");
  assert.equal(select.value, "3");
  await el(c.preview).click();
  assert.equal(calls.at(-1).path, c.path + "/3/audio");
  const removing = el(c.remove).click();
  assert.equal(el("confirm").open, true);
  await edit(field, "Blue");
  await el("yes").click();
  await removing;
  assert.equal(calls.findLast(c => c.method === "DELETE").path, c.path + "/3");
  assert.equal(el(c.count).textContent, "匹配 2 / 2 首");
  await edit(field, "");
  assert.equal(select.value, "1", "the original ID no longer exists");
  if (!bgm) {
    state.phase = "idle";
    await tick();
    assert.equal(el("playTrack").disabled, true);
    assert.equal(el(c.preview).disabled, false);
    state.phase = "live";
    await tick();
  }
}

async function checkAsyncUpdates({ el, lists, delayed }, c, failOldRequest) {
  const old = { started: Promise.withResolvers(), result: Promise.withResolvers() };
  const fresh = { started: Promise.withResolvers(), result: Promise.withResolvers() };
  delayed.set(c.path, [old, fresh]);
  const upload = id => {
    const input = el(id);
    input.files = [new File([], id + ".wav", { type: "audio/wav" })];
    return input.dispatch("change");
  };
  const first = upload(c.imports[0]);
  await old.started.promise;
  const second = upload(c.imports[1]);
  await fresh.started.promise;
  await edit(el(c.select), "2", "change");
  await edit(el(c.filter), "Dawn");
  fresh.result.resolve([tracks[2], tracks[1]]);
  await second;
  if (failOldRequest) old.result.reject(Error("obsolete library response"));
  else old.result.resolve([...tracks, { id: "4", title: "Stale", duration_ms: 1000 }]);
  await first;
  assert.notEqual(el("notice").textContent, "obsolete library response");
  assert.equal(el(c.count).textContent, "匹配 1 / 2 首");
  await edit(el(c.filter), "");
  assert.deepEqual(el(c.select).options.map(o => o.value), ["3", "2"]);
  assert.equal(el(c.select).value, "2");
  lists.set(c.path, [tracks[2], tracks[1]]);
}

async function checkClear({ el, state, tick, calls }, c) {
  await edit(el(c.filter), "absent");
  const clearing = el(c.clear).click();
  await el("yes").click();
  await clearing;
  assert.equal(calls.findLast(call => call.method === "DELETE").path, c.path);
  assert.equal(el(c.count).textContent, "匹配 0 / 0 首");
  await edit(el(c.filter), "");
  assert.equal(el(c.count).textContent, "共 0 首");
  for (const id of [c.remove, c.preview, c.clear]) assert.equal(el(id).disabled, true);
  if (c.path === "/api/bgm") {
    Object.assign(state, { bgm_playing: false, bgm_requested: true, bgm_requests: ["Queued track"] });
    await tick();
    assert.equal(el("toggleBgm").disabled, false);
    assert.equal(el("nextBgm").disabled, false);
    Object.assign(state, { bgm_requested: false, bgm_requests: [] });
    await tick();
    assert.equal(el("toggleBgm").disabled, true);
    assert.equal(el("nextBgm").disabled, true);
  }
}

async function checkShortcuts(t, { el }) {
  const pairs = [["musicTerm", "searchMusic"], ["musicPlaylist", "importPlaylist"], ["simText", "simChat"],
    ["obsPass", "setupObs"], ["streamKey", "saveStream"]].map(ids => ids.map(el));
  for (const row of [...el("viduKey").children, ...el("keys").children]) pairs.push(row.children[1].children);
  assert.equal(pairs.length, 9);
  pairs.push([el("line"), el("send")]);
  for (const [input, button] of pairs) {
    const composer = input === el("line");
    const click = t.mock.method(button, "click", () => {});
    const key = (extra = {}) => input.dispatch("keydown", { key: "Enter", ctrlKey: composer, ...extra });
    await key({ isComposing: true }); await key({ keyCode: 229 }); await key({ repeat: true });
    await key({ ctrlKey: !composer }); await key({ key: "Tab" });
    button.disabled = true;
    await key();
    assert.equal(click.mock.callCount(), 0);
    button.disabled = false;
    let prevented = false;
    await key({ preventDefault() { prevented = true; } });
    assert.equal(prevented, true);
    assert.equal(click.mock.callCount(), 1);
    if (composer) {
      await key({ ctrlKey: false, metaKey: true });
      assert.equal(click.mock.callCount(), 2);
    }
  }
}

async function checkComposer({ el, calls, state, tick }) {
  const line = el("line"), counter = el("charCount"), modes = el("modes");
  assert.doesNotMatch(html.match(/<textarea\b[^>]*\bid="line"[^>]*>/)[0], /maxlength/i);
  for (const button of modes.children) {
    const mode = button.dataset.mode, limit = mode === "action" ? 500 : 600;
    const text = "🎵".repeat(limit - 2) + "e\u0301";
    await modes.dispatch("click", { target: { closest: () => button } });
    await edit(line, text + "字");
    assert.equal(counter.textContent, (limit + 1) + " / " + limit);
    assert.equal(line.getAttribute("aria-invalid"), "true");
    const before = calls.length;
    await el("send").click();
    if (mode !== "action") await el("audition").click();
    assert.equal(calls.length, before);
    if (mode === "say") {
      state.phase = "idle";
      await tick();
      const beforeSoundcheck = calls.length;
      await el("soundcheck").click();
      assert.equal(calls.length, beforeSoundcheck);
      await edit(line, text);
      await el("soundcheck").click();
      assert.equal(calls.findLast(c => c.path === "/api/soundcheck").body.text, text);
      state.phase = "live";
      await tick();
    }
    await edit(line, "\u0085" + text + "\n");
    assert.equal(counter.textContent, limit + " / " + limit);
    assert.equal(line.getAttribute("aria-invalid"), "false");
    if (mode !== "action") {
      await el("audition").click();
      assert.equal(calls.at(-1).path, mode === "reply" ? "/api/preview/reply" : "/api/preview");
      assert.equal(calls.at(-1).body.text, text);
    }
    await el("send").click();
    assert.deepEqual(calls.findLast(c => c.path === "/api/command").body, { kind: mode, text });
    assert.equal(counter.textContent, "0 / " + limit);
    if (mode === "reply") {
      await edit(line, text);
      await modes.dispatch("click", { target: { closest: () => modes.children[2] } });
      assert.equal(line.value, text);
      assert.equal(counter.textContent, "600 / 500");
    }
  }
}

async function checkComposerWhitespace({ el, calls }) {
  const cases = JSON.parse(await readFile(new URL("./fixtures/composer-whitespace.json", import.meta.url)));
  for (const [raw, expected] of cases) {
    await edit(el("line"), raw);
    assert.equal(el("charCount").textContent, Array.from(expected).length + " / 600");
    const before = calls.length;
    await el("send").click();
    if (expected) assert.deepEqual(calls.findLast(c => c.path === "/api/command").body, { kind: "say", text: expected });
    else assert.equal(calls.length, before);
  }
}

test("Desk library selection, keyboard actions and Unicode limits", async t => {
  const ui = await desk(t);
  for (const c of catalogs) {
    await t.test(c.path + " filtering and item actions", () => checkCatalog(ui, c));
    await t.test(c.path + " overlapping imports keep the latest catalog, query and selection", async () => {
      for (const failOldRequest of [false, true]) await checkAsyncUpdates(ui, c, failOldRequest);
    });
    await t.test(c.path + " clear uses the whole catalog even with zero matches", () => checkClear(ui, c));
  }
  await t.test("the counter and submitted text use Unicode White_Space", () => checkComposerWhitespace(ui));
  await t.test("speech, reply, stage sound check and action enforce their codepoint boundaries", () => checkComposer(ui));
  await t.test("Enter uses the adjacent action and respects IME, repeats and disabled buttons", sub => checkShortcuts(sub, ui));
});
