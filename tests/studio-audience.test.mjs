import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { studioDocument } from "./helpers/studio-document.mjs";

const turn = () => new Promise(resolve => setImmediate(resolve));
const html = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
const chat = (seq, author, raw_text) => ({ seq, at: 1, kind: "抖音·弹幕", text: author + " · " + raw_text, author, raw_text });

async function desk(t) {
  const document = studioDocument(), el = document.getElementById;
  Object.assign(document, { documentElement: {}, body: document.createElement("body"), title: "",
    querySelector: () => null, createTreeWalker: () => ({ nextNode: () => null }) });
  for (const [key, value] of Object.entries({
    document, NodeFilter: { SHOW_TEXT: 4 }, location: { hash: "" }, Option: class {},
    localStorage: { getItem: key => key === "vorela.ui-lang" ? "en" : null }, sessionStorage: { getItem: () => "token" },
  })) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => previous ? Object.defineProperty(globalThis, key, previous) : delete globalThis[key]);
  }
  const modes = {};
  for (const [, mode] of html.matchAll(/data-mode="([^"]+)"/g)) {
    modes[mode] = document.createElement("button");
    modes[mode].dataset.mode = mode;
    el("modes").append(modes[mode]);
  }
  const state = { phase: "idle", boot_id: "desk", events_seq: 0, metrics: {}, events: [], bgm_requests: [] };
  const settings = { live_language: "zh" }, commands = [], previews = [], initialConfig = Promise.withResolvers();
  el("audio").play = async () => {};
  let tick, commandResponse;
  t.mock.timers.enable({ apis: ["setTimeout"] });
  t.mock.method(globalThis, "setInterval", fn => { tick = fn; return 1; });
  t.mock.method(globalThis, "fetch", async (path, options) => {
    if (path instanceof URL) return new Response(await readFile(path));
    switch (path) {
      case "/api/status": return Response.json(state);
      case "/api/config":
        await initialConfig.promise;
        return Response.json({ settings, keys: {} });
      case "/api/tracks": case "/api/dances": case "/api/bgm": return Response.json([]);
      case "/api/preview/reply": case "/api/preview":
        previews.push({ path, ...JSON.parse(options.body) });
        return new Response(null, { headers: { "Content-Type": "audio/wav" } });
      case "/api/command":
        commands.push(JSON.parse(options.body));
        return commandResponse ?? Response.json({ ok: true });
      default: throw Error("Unexpected request " + path);
    }
  });
  await import("../web/studio.js");
  await turn();
  return {
    el, state, settings, commands, previews, modes, tick, initialConfig,
    async show(events) { state.events = events; state.events_seq++; await tick(); },
    buttons: (index = 0) => el("audienceFeed").children[index].children.at(-1).children,
    setMode: mode => el("modes").dispatch("click", { target: { closest: () => modes[mode] } }),
    async edit(value, event, caret = value.length) {
      Object.assign(el("line"), { value, selectionEnd: caret });
      await el("line").dispatch("input", event);
    },
    holdCommand() {
      const gate = Promise.withResolvers();
      commandResponse = gate.promise;
      return (response = Response.json({ ok: true })) => { commandResponse = undefined; gate.resolve(response); };
    },
    async endGesture() { t.mock.timers.tick(1000); await turn(); },
  };
}

async function streamLanguage(ui) {
  const { state, el, buttons } = ui;
  state.phase = "live";
  await ui.show([chat(1, "小青", "晚上好"), { at: 1, kind: "抖音·礼物", text: "小青 · 花" }]);
  const [reply, fill] = buttons(), paints = el("audienceFeed").paints;
  assert.equal(reply.disabled, true);
  assert.equal(fill.disabled, true);
  assert.equal(buttons(1)[0].disabled, false);
  ui.initialConfig.resolve();
  await turn();
  assert.equal(el("audienceFeed").paints, paints);
  assert.equal(reply.disabled, false);
  assert.equal(fill.disabled, false);
}

async function doubleClick(ui) {
  const { el, state, commands, buttons } = ui;
  const row = chat(1, "小青", "晚上好");
  state.phase = "idle";
  await ui.show([row, { at: 2, kind: "动作", text: "wave" }]);
  const [first, fill] = buttons(), paints = el("audienceFeed").paints;
  assert.deepEqual([first.textContent, fill.textContent], ["AI reply", "Use draft"]);
  assert.equal(el("events").children[0].children.length, 3);
  assert.equal(el("audienceFeed").children.length, 1);
  assert.equal(first.disabled, true);
  await first.dispatch("click");
  await fill.click();
  assert.equal(commands.length, 0);
  assert.equal(el("line").value, row.raw_text);
  state.phase = "live";
  await ui.tick();
  assert.equal(el("audienceFeed").paints, paints);
  await first.click(); // The POST has already returned before the second click.
  assert.deepEqual(commands.at(-1), { kind: "reply", text: row.raw_text, viewer: row.author });
  await first.dispatch("click", { detail: 2 });
  await ui.show([row, { ...row, seq: 2 }]);
  const [replacement] = buttons(1);
  assert.equal(replacement.disabled, true);
  await replacement.dispatch("click", { detail: 1 });
  assert.equal(commands.length, 1);
  await buttons()[0].click(); // Two genuine messages can share text, author and timestamp.
  assert.equal(commands.length, 2);
  await ui.endGesture();
  assert.equal(replacement.disabled, false);
  const acknowledge = ui.holdCommand(), slow = replacement.click();
  await ui.endGesture();
  assert.equal(replacement.disabled, true, "a pending request outlives the gesture guard");
  await replacement.dispatch("click");
  assert.equal(commands.length, 3);
  state.phase = "reconnecting";
  await ui.tick();
  acknowledge();
  await slow;
  assert.equal(replacement.disabled, true);
  state.phase = "live";
  await ui.tick();
  assert.equal(replacement.disabled, false);
  assert.equal(el("line").value, row.raw_text, "direct replies leave a draft intact");
}

async function draftRace(ui) {
  const { el, buttons, commands, modes } = ui;
  const left = chat(3, "阿青 · 一", "同一条提问"), right = chat(4, "阿青 · 二", left.raw_text);
  await ui.show([left, right]);
  await buttons(1)[1].click();
  assert.equal(modes.reply.getAttribute("aria-pressed"), "true");
  assert.equal(el("line").focused, true);
  const ackFirst = ui.holdCommand(), first = el("send").click();
  await buttons()[1].click();
  ackFirst();
  await first;
  assert.equal(commands.at(-1).viewer, left.author);
  assert.equal(el("line").value, right.raw_text, "a new prefill with identical words is still a new draft");

  const ackSecond = ui.holdCommand(), second = el("send").click();
  assert.equal(commands.at(-1).viewer, right.author);
  await ui.edit("改过的提问");
  ackSecond();
  await second;
  assert.equal(el("line").value, "改过的提问");
  await ui.setMode("reply");
  const reject = ui.holdCommand(), failed = el("send").click();
  reject(Response.json({ error: "queue full" }, { status: 400 }));
  await failed;
  assert.equal(el("notice").textContent, "queue full");
  assert.equal(el("line").value, "改过的提问");
  await el("send").click();
  assert.deepEqual(commands.at(-1), { kind: "reply", text: "改过的提问", viewer: right.author });
  assert.equal(el("line").value, "");
  await ui.edit("下一个问题");
  await el("send").click();
  assert.deepEqual(commands.at(-1), { kind: "reply", text: "下一个问题" });

  await buttons()[1].click();
  await ui.setMode("say");
  await ui.setMode("reply");
  await el("send").click();
  assert.deepEqual(commands.at(-1), { kind: "reply", text: right.raw_text });
}

async function shiftedRow(ui) {
  const older = chat(70, "小安", "好呀"), first = chat(71, "阿青", "你好"), next = chat(72, "小雨", "晚安");
  const count = ui.commands.length;
  const clickAt = (row, y, at) => ui.buttons(row)[0].dispatch("click", {
    detail: 1, clientX: 105, clientY: y, timeStamp: at,
  });
  await ui.show([older, first]);
  await clickAt(0, 40, 1000);
  await ui.show([older, first, next]);
  await clickAt(0, 40, 1017); // Chromium resets the click count when the button under the pointer changes.
  await clickAt(0, 41, 1034);
  assert.deepEqual(ui.commands.slice(count).map(c => c.viewer), [first.author]);
  await ui.endGesture();
  await clickAt(0, 40, 2000);
  await clickAt(2, 120, 2017); // Moving to a different row starts a distinct gesture.
  assert.deepEqual(ui.commands.slice(count).map(c => c.viewer), [first.author, next.author, older.author]);
}

async function replyAudition(ui) {
  const { el, commands, previews } = ui, row = chat(73, "小雨", "能再唱一首吗");
  const text = "🎵".repeat(600), count = commands.length;
  await ui.show([row]);
  await ui.buttons()[1].click();
  await ui.edit("", { inputType: "deleteContentBackward" });
  await ui.edit(text, { inputType: "insertText" });
  await el("audition").click();
  assert.deepEqual(previews.at(-1), { path: "/api/preview/reply", text, viewer: row.author });
  assert.equal(commands.length, count);
  assert.equal(el("line").value, text);
  await el("send").click();
  assert.deepEqual(commands.at(-1), { kind: "reply", text, viewer: row.author });
  await ui.edit("下一条");
  await el("audition").click();
  assert.deepEqual(previews.at(-1), { path: "/api/preview/reply", text: "下一条" });
  await ui.buttons()[1].click();
  await ui.setMode("say");
  await el("audition").click();
  assert.deepEqual(previews.at(-1), { path: "/api/preview", text: row.raw_text });
}

async function imeShortcut(ui) {
  const { el, commands } = ui, line = el("line"), count = commands.length;
  const shortcut = async flags => {
    await line.dispatch("keydown", { key: "Enter", ctrlKey: true, ...flags });
    await turn();
  };
  const row = chat(74, "小雨", "你好");
  await ui.show([row]);
  await ui.buttons()[1].click();
  await line.dispatch("compositionstart");
  await ui.edit("候选", { isComposing: true });
  await shortcut({ isComposing: true });
  await shortcut({ isComposing: false }); // The composition session is still open.
  assert.equal(commands.length, count);
  assert.equal(line.value, "候选");
  await line.dispatch("compositionend");
  await shortcut({ isComposing: true });
  await shortcut({ keyCode: 229 });
  await shortcut({ repeat: true });
  assert.equal(commands.length, count);
  assert.equal(line.value, "候选");
  for (const flags of [{}, { ctrlKey: false, metaKey: true }]) {
    await ui.buttons()[1].click();
    await shortcut(flags);
    assert.deepEqual(commands.at(-1), { kind: "reply", text: row.raw_text, viewer: row.author });
    assert.equal(line.value, "");
  }
  assert.equal(commands.length, count + 2);
}

async function unicodeDraft(ui) {
  const { el, buttons, commands, previews } = ui;
  const emoji = "😀".repeat(600), row = chat(5, "小青", "\u0085" + emoji + "花");
  const textarea = html.match(/<textarea\b[^>]*\bid="line"[^>]*>/)[0];
  const nativeLimit = Number(textarea.match(/\bmaxlength="(\d+)"/i)?.[1] ?? Infinity);
  assert.ok(nativeLimit >= emoji.length, "the browser must accept 600 astral characters");
  await ui.show([row]);
  await buttons()[1].click();
  assert.equal(el("line").value, emoji);
  assert.equal(el("charCount").textContent, "600 / 600");
  await el("send").click();
  assert.deepEqual(commands.at(-1), { kind: "reply", text: emoji, viewer: row.author });
  await buttons()[0].click();
  assert.deepEqual(commands.at(-1), { kind: "reply", text: emoji, viewer: row.author });

  const mixed = "字".repeat(599) + "😀";
  await buttons()[1].click();
  const sent = commands.length, auditioned = previews.length;
  await ui.edit(mixed + "🌸");
  assert.equal(el("line").value, mixed + "🌸");
  assert.equal(el("charCount").textContent, "601 / 600");
  await el("audition").click();
  await el("send").click();
  assert.equal(previews.length, auditioned);
  assert.equal(commands.length, sent);
  await ui.edit("插" + mixed, {}, 1);
  assert.equal(el("line").value, "插" + mixed, "editing a full draft must preserve the untouched suffix");
  assert.equal(el("line").selectionEnd, 1);
  await ui.edit(emoji + "花", { isComposing: true });
  assert.equal(el("line").value, emoji + "花");
  await el("line").dispatch("compositionend");
  assert.equal(el("line").value, emoji + "花");
  assert.equal(el("line").getAttribute("aria-invalid"), "true");
  await ui.edit("\u0085" + mixed + "\u3000");
  await el("audition").click();
  assert.deepEqual(previews.at(-1), { path: "/api/preview/reply", text: mixed, viewer: row.author });
  await el("send").click();
  assert.deepEqual(commands.at(-1), { kind: "reply", text: mixed, viewer: row.author });
}

async function giftMetadata(ui) {
  const { el, buttons, commands, modes } = ui;
  const name = "Rose · Gold", comment = "再来一首 · " + "🎵".repeat(590);
  const raw_text = name + "×5 · " + comment;
  const gift = { at: 1, seq: 6, kind: "抖音·礼物", author: "金 · 花", text: "金 · 花 · " + raw_text,
    raw_text, gift_name: name, gift_count: 5 };
  await ui.show([gift]);
  await buttons()[1].click();
  assert.equal(modes.say.getAttribute("aria-pressed"), "true");
  assert.equal(el("line").value, "谢谢你送的Rose · Gold×5！");
  await el("send").click();
  assert.deepEqual(commands.at(-1), { kind: "say", text: "谢谢你送的Rose · Gold×5！" });
  await buttons()[0].click();
  const prompt = commands.at(-1);
  assert.deepEqual([prompt.kind, prompt.viewer], ["reply", gift.author]);
  assert.ok(prompt.text.startsWith("请感谢观众送来的礼物，并回应附言（如有）：Rose · Gold×5 · 再来一首 · "));
  assert.equal(Array.from(prompt.text).length, 600);
  assert.ok(prompt.text.isWellFormed());

  ui.settings.live_language = "en";
  const { loadConfig } = await import("../web/settings.js");
  await loadConfig();
  await buttons()[1].click();
  assert.equal(el("line").value, "Thank you for the Rose · Gold x5!");
  const paints = el("audienceFeed").paints;
  await ui.show([{ ...gift, gift_name: name + "×5", gift_count: 1 }]);
  assert.equal(el("audienceFeed").paints, paints + 1, "structured-only changes refresh the actions");
  await buttons()[1].click();
  assert.equal(el("line").value, "Thank you for the Rose · Gold×5!");
  await ui.endGesture();
  await buttons()[0].click();
  assert.match(commands.at(-1).text, /^Thank the viewer.*Rose · Gold×5 · 再来一首/u);
}

async function legacyEvents(ui) {
  const { el, buttons, commands } = ui;
  ui.settings.live_language = "en";
  const { loadConfig } = await import("../web/settings.js");
  await loadConfig();
  const legacy = "旧观众 · 留言 · 一";
  await ui.show([{ at: 1, kind: "抖音·弹幕", text: legacy }, { at: 2, kind: "本机·礼物", text: "Alice · Rose" }]);
  await buttons(1)[1].click();
  assert.equal(el("line").value, legacy);
  await buttons(1)[0].click();
  assert.deepEqual(commands.at(-1), { kind: "reply", text: legacy });
  await buttons()[1].click();
  assert.equal(el("line").value, "Thank you for the gift!");
  await buttons()[0].click();
  assert.ok(commands.at(-1).text.endsWith("Alice · Rose"));
  assert.equal(commands.at(-1).viewer, undefined);
}

test("the studio routes audience actions through the command API and the editable composer", async t => {
  const ui = await desk(t);
  await t.test("gift actions wait for the stream language when the initial settings request is slow", () => streamLanguage(ui));
  ui.initialConfig.resolve();
  await turn();
  ui.state.phase = "live";
  await t.test("fast clicks and feed repaints queue one reply per gesture and row", () => doubleClick(ui));
  await t.test("a feed prepend cannot retarget a second pointer click to another viewer", () => shiftedRow(ui));
  await t.test("late acknowledgments preserve the latest draft and viewer", () => draftRace(ui));
  await t.test("audition and send keep the viewer when the entire prefilled reply is rewritten", () => replyAudition(ui));
  await t.test("composition, key code 229 and key repeats do not submit a draft", () => imeShortcut(ui));
  await t.test("prefill, manual input and one-click replies use Unicode code points", () => unicodeDraft(ui));
  await t.test("gift actions preserve separators and counts and use the stream language", () => giftMetadata(ui));
  await t.test("legacy rows work with just kind, display text and timestamp", () => legacyEvents(ui));
});
