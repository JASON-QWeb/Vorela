import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const turn = () => new Promise(resolve => setImmediate(resolve));

function studioDocument() {
  const nodes = new Map();
  const element = () => ({
    value: "", dataset: {}, options: [], classList: { toggle() {} },
    querySelectorAll: () => [], addEventListener() {}, removeAttribute() {},
    append() {}, add(option) { this.options.push(option); },
    replaceChildren() { this.options = []; },
  });
  const getElementById = id => {
    if (!nodes.has(id)) nodes.set(id, element());
    return nodes.get(id);
  };
  getElementById("settings").elements = { namedItem: getElementById };
  return { getElementById, createElement: element, querySelectorAll: () => [] };
}

test("Studio polls and loads healthy catalogs while another catalog fails or is still pending", async t => {
  const document = studioDocument(), node = document.getElementById;
  for (const [key, value] of Object.entries({
    document, location: { hash: "" }, localStorage: { getItem: () => null },
    sessionStorage: { getItem: () => "test-token" },
    Option: class { constructor(text, value) { this.text = text; this.value = value; } },
  })) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => original ? Object.defineProperty(globalThis, key, original) : delete globalThis[key]);
  }
  const intervals = [], failed = Promise.withResolvers(), bgm = Promise.withResolvers();
  let polls = 0;
  t.mock.method(globalThis, "setInterval", (run, ms) => intervals.push({ run, ms }));
  t.mock.method(globalThis, "setTimeout", () => 1);
  t.mock.method(globalThis, "fetch", async url => {
    if (url instanceof URL) return new Response(await readFile(url));
    switch (url) {
      case "/api/dances":
        failed.resolve();
        return Response.json({ error: "dance catalog unavailable" }, { status: 500 });
      case "/api/bgm": return bgm.promise;
      case "/api/config": return Response.json({ settings: {}, keys: {} });
      case "/api/tracks": return Response.json([{ title: "Track", id: "track", duration_ms: 3000 }]);
      case "/api/status": return Response.json({ phase: ++polls === 1 ? "idle" : "ended",
        events: [], metrics: {}, bgm_requests: [] });
      default: throw Error("Unexpected request " + url);
    }
  });

  const startup = import("../web/studio.js");
  await Promise.race([failed.promise, startup]);
  await turn();
  assert.equal(polls, 1);
  assert.equal(node("phase").textContent, "待机");
  assert.deepEqual(intervals.map(i => i.ms), [1200]);
  assert.equal(node("tracks").options[0].value, "track");
  assert.match(node("notice").textContent, /dance catalog unavailable/);
  await intervals[0].run();
  assert.equal(node("phase").textContent, "已结束");
  bgm.resolve(Response.json({ error: "BGM catalog unavailable" }, { status: 503 }));
  await startup;
  await turn();
  assert.match(node("notice").textContent, /dance catalog unavailable/);
  assert.match(node("notice").textContent, /BGM catalog unavailable/);
  assert.equal(polls, 2);
});
