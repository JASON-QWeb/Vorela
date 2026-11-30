import assert from "node:assert/strict";
import test from "node:test";
import { liveAudioSaver } from "../web/live-audio.js";

const turn = () => new Promise(resolve => setImmediate(resolve));

function preference(initial = false) {
  let value = initial, revision = { boot: "first", seq: 0, edit: null };
  const snapshot = () => ({ subtitles: value, subtitle_revision: revision });
  function write(body) {
    if (body.subtitle_revision?.boot !== revision.boot || body.subtitle_revision.seq !== revision.seq) {
      throw Object.assign(Error("Conflict"), { status: 409, data: snapshot() });
    }
    value = body.subtitles;
    revision = { ...revision, seq: revision.seq + 1, edit: body.edit_id };
    return snapshot();
  }
  return { write, snapshot };
}

function consoleFor(server, options = {}) {
  const requests = [], form = {}, errors = [];
  const saver = liveAudioSaver({
    write: async (body, path) => {
      requests.push({ body, path });
      return (options.write ?? server.write)(body, path);
    },
    delay: options.delay ?? (async () => {}),
    syncForm: patch => Object.assign(form, patch), unsaved: error => errors.push(error),
  });
  const poll = () => {
    const reply = server.snapshot();
    Object.assign(form, saver.overlay()(reply, reply.subtitle_revision));
  };
  poll();
  return { saver, requests, form, errors, poll };
}

test("a lost On acknowledgement cannot overwrite another console's confirmed Off, even before polling", async () => {
  const server = preference(), backoff = Promise.withResolvers(), lost = Promise.withResolvers();
  let first = true;
  const a = consoleFor(server, {
    write(body) {
      const reply = server.write(body);
      if (first) { first = false; throw TypeError("Connection closed after commit"); }
      return reply;
    },
    delay() { lost.resolve(); return backoff.promise; },
  });
  a.saver.push({ subtitles: true });
  const retry = a.saver.flush();
  await lost.promise;
  const b = consoleFor(server);
  b.saver.push({ subtitles: false });
  await b.saver.flush();
  const off = server.snapshot();
  backoff.resolve();
  await retry;
  assert.deepEqual(a.requests.map(r => r.body.subtitle_revision.seq), [0, 0]);
  assert.equal(a.requests[0].body.edit_id, a.requests[1].body.edit_id);
  assert.deepEqual(server.snapshot(), off);
  assert.equal(a.form.subtitles, false);
  assert.equal(a.saver.hasPending(), false);
  a.saver.push({ subtitles: true });
  await a.saver.flush();
  assert.deepEqual(a.requests.at(-1).body.subtitle_revision, off.subtitle_revision);
  assert.equal(server.snapshot().subtitles, true);
});

test("saving only an action gap after three caption failures never sends the failed caption", async () => {
  const server = preference(), writes = [];
  const a = consoleFor(server, { write() { throw TypeError("Offline"); } });
  a.saver.push({ subtitles: true });
  await a.saver.flush();
  assert.equal(a.requests.length, 3);
  assert.equal(a.errors.at(-1).message, "Offline");
  const b = consoleFor(server);
  b.saver.push({ subtitles: false });
  await b.saver.flush();
  await a.saver.saveSettings({ action_gap: 19 }, async patch => writes.push(patch));
  assert.deepEqual(writes, [{ action_gap: 19 }]);
  assert.equal(a.requests.length, 3);
  assert.equal(a.saver.hasPending(), true, "the other field's save cannot acknowledge a failed edit");
  a.poll();
  assert.equal(a.form.subtitles, false);
  assert.equal(a.saver.hasPending(), false);
  assert.equal(a.errors.at(-1), null);
});

test("a newer local click survives its own predecessor's lost response", async () => {
  const server = preference(), request = Promise.withResolvers();
  let first = true;
  const a = consoleFor(server, { async write(body) {
    const reply = server.write(body);
    if (first) { first = false; await request.promise; }
    return reply;
  } });
  a.saver.push({ subtitles: true });
  const flush = a.saver.flush();
  a.saver.push({ subtitles: false });
  request.reject(TypeError("Lost"));
  await flush;
  assert.deepEqual(a.requests.map(r => [r.body.subtitles, r.body.subtitle_revision.seq]), [
    [true, 0], [false, 0], [false, 1],
  ]);
  assert.equal(server.snapshot().subtitles, false);
  assert.equal(a.saver.hasPending(), false);
});

test("a caption changed during backoff shares the three-attempt budget with its pending debounce", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const failure = Object.assign(Error("Unavailable"), { status: 503 });
  const a = consoleFor(preference(), { write() { throw failure; },
    delay: ms => new Promise(resolve => setTimeout(resolve, ms)) });
  async function advance(ms) { t.mock.timers.tick(ms); await turn(); }
  a.saver.push({ subtitles: true });
  await advance(180);
  a.saver.push({ subtitles: false });
  for (const ms of [180, 70, 500, 1000]) await advance(ms);
  assert.deepEqual(a.requests.map(r => r.body.subtitles), [true, false, false]);
  assert.deepEqual(a.errors, [failure]);
});

test("caption Off and its retry reach the server while another live control write is stalled", async t => {
  const timers = new Map();
  t.mock.method(globalThis, "setTimeout", (fn, ms) => { timers.set(fn, ms); return fn; });
  t.mock.method(globalThis, "clearTimeout", fn => timers.delete(fn));
  for (const patch of [{ bgm_volume: 20 }, { auto_thank_gifts: false }]) {
    const server = preference(true), other = Promise.withResolvers(), started = Promise.withResolvers();
    let attempts = 0;
    const a = consoleFor(server, { async write(body) {
      if (!("subtitles" in body)) { started.resolve(); await other.promise; return {}; }
      if (++attempts === 1) throw TypeError("Transient caption failure");
      return server.write(body);
    } });
    // The integrated studio also routes audience controls through /api/live-controls.
    if (!a.saver.supports(Object.keys(patch)[0])) continue;
    a.saver.push(patch);
    const flushing = a.saver.flush();
    await started.promise;
    a.saver.push({ subtitles: false });
    const debounce = [...timers].find(([, ms]) => ms === 180)[0];
    debounce();
    await turn();
    assert.equal(server.snapshot().subtitles, false);
    assert.equal(attempts, 2);
    assert.deepEqual(a.requests.slice(1).map(r => r.path), ["/api/live-controls", "/api/live-controls"]);
    other.resolve();
    await flushing;
  }
});
