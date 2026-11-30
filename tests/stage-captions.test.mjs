import test from "node:test";
import assert from "node:assert/strict";
import { connectableRtc, stage, turn } from "./helpers/stage.mjs";

for (const transport of ["SSE", "heartbeat", "legacy SSE"]) {
  const legacy = transport === "legacy SSE";
  const name = legacy ? "legacy SSE recognizes changed caption text at the same deadline"
    : `a new caption publication with identical text and deadline appears over ${transport}`;
  test(name, async () => {
    const first = Promise.withResolvers();
    const { app, boot, streams, node, network, response, advanceTo, wallTime, rollBackClock, rtcSdk } = await stage(() => first.promise);
    connectableRtc(rtcSdk);
    const sub = node("sub");
    const snapshot = { ...boot, rtc: { channel_id: "42" }, live_id: "room", subtitle: "same words",
      subtitle_until: wallTime() + 2100, subtitle_deadline_ms: 2100 };
    const firstId = legacy ? {} : { subtitle_id: "first" };
    const original = { ...snapshot, ...firstId, subtitle_ttl_ms: 1350, server_time_ms: 750 };
    advanceTo(750);
    rollBackClock(1000);
    first.resolve(response(original));
    await turn();
    assert.equal(sub.textContent, snapshot.subtitle);
    const event = fields => streams[0].event({ ...snapshot, event: "subtitle_state", ...fields });
    const poll = fields => {
      network.heartbeat = () => response({ ...snapshot, ...fields });
      return app.poll();
    };

    advanceTo(1000);
    streams[0].event({ ...boot, event: "bgm_state", media_version: 2, bgm: { enabled: false } });
    await poll({ ...firstId, media_version: 2, server_time_ms: 1000, subtitle_ttl_ms: 1100 });
    advanceTo(1349);
    assert.equal(sub.textContent, snapshot.subtitle);
    advanceTo(1350);
    assert.equal(sub.textContent, "");
    advanceTo(1400);
    const remaining = { media_version: 2, server_time_ms: 1400, subtitle_ttl_ms: 700 };
    await poll({ ...remaining, ...firstId });
    event(remaining); // A legacy snapshot for the same publication omits its ID.
    assert.equal(sub.textContent, "");

    const replacement = legacy ? { subtitle: "different words" } : { subtitle: snapshot.subtitle, subtitle_id: "second" };
    const next = { ...remaining, ...replacement, media_version: 4 };
    if (transport === "heartbeat") {
      await poll(next); // A reconnect can skip the intervening clear.
    } else {
      event({ media_version: 3, subtitle: "", subtitle_id: null, subtitle_ttl_ms: 0 });
      event(next);
    }
    assert.equal(sub.textContent, replacement.subtitle, "the second publication has 700ms left");
    event({ ...remaining, ...firstId }); // Delayed before the new publication.
    event(next);
    advanceTo(2099);
    assert.equal(sub.textContent, replacement.subtitle);
    advanceTo(2100);
    assert.equal(sub.textContent, "");
  });
}

test("a server restart begins a new caption clock and late events from the old boot stay hidden", async t => {
  async function startPage(bootId, id) {
    const first = Promise.withResolvers();
    const page = await stage(() => first.promise);
    connectableRtc(page.rtcSdk);
    const line = { ...page.boot, boot_id: bootId, live_id: "room", rtc: { channel_id: "42" },
      subtitle: "same words", subtitle_id: id, subtitle_until: page.wallTime() + 2100,
      subtitle_deadline_ms: 2100, subtitle_ttl_ms: 2100, server_time_ms: 0 };
    first.resolve(page.response(line));
    await turn();
    return { page, line };
  }

  const { page: old, line } = await startPage("old boot", "first");
  assert.equal(old.node("sub").textContent, line.subtitle);
  old.advanceTo(2100);
  const replacement = { ...line, boot_id: "new boot", subtitle_id: "second" };
  old.streams[0].event({ ...replacement, event: "subtitle_state" });
  assert.equal(old.node("sub").textContent, "");
  const reload = t.mock.method(old.location, "reload");
  old.network.heartbeat = () => old.response(replacement);
  await old.app.poll();
  assert.equal(reload.mock.callCount(), 1);

  const { page } = await startPage(replacement.boot_id, replacement.subtitle_id);
  assert.equal(page.node("sub").textContent, replacement.subtitle);
  page.streams[0].event({ ...line, event: "subtitle_state", media_version: 100, subtitle: "" });
  page.advanceTo(2099);
  assert.equal(page.node("sub").textContent, replacement.subtitle);
  page.advanceTo(2100);
  assert.equal(page.node("sub").textContent, "");
});
