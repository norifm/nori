import assert from "node:assert/strict";
import test from "node:test";
import { PlaybackReads } from "../src/state/playback.ts";

const rows = [
  { index: 2, id: "a", source: "other", title: "Another source" },
  { index: 0, id: "a", title: "Twice" },
  { index: 1, id: "a", title: "Twice" },
];
const report = (queue, positionMs = 0, current = 0) => ({ value: JSON.stringify({ queue, positionMs, current }) });

test("seeking a ten thousand song queue keeps the original rows", async () => {
  const reads = new PlaybackReads();
  const songs = Array.from({ length: 10_000 }, (_, index) => ({ index, id: "repeat" }));
  const first = await reads.read(0, async () => report(songs));
  const sought = await reads.read(0, async (_, held) => {
    assert.ok(held);
    return report(null, 30_000);
  });
  assert.equal(sought.now.queue, first.now.queue);
  assert.equal(sought.now.queue.at(-1).index, 9_999);
  assert.equal(sought.key, first.key);
  assert.ok(sought.key.length < 100);
});

test("status reuses the acknowledged rows without putting them in the redraw key", async () => {
  const reads = new PlaybackReads();
  let sent;
  const first = await reads.read(0, async (request) => {
    sent = request;
    return report(rows);
  });
  assert.deepEqual(first.now.queue, rows);
  assert.ok(!first.key.includes("Twice"));
  const moved = await reads.read(0, async (_, held) => {
    assert.equal(held, sent);
    return report(null, 500);
  });
  assert.equal(moved.now.queue, first.now.queue);
  assert.equal(moved.key, first.key);
  assert.equal(moved.now.positionMs, 500);
  const next = await reads.read(0, async () => report(null, 0, 1));
  assert.equal(next.now.queue, first.now.queue);
  assert.notEqual(next.key, moved.key);

  const updated = await reads.read(1, async (_, held) => {
    assert.equal(held, undefined);
    return report([{ ...rows[0], starred: true, by: "Guest" }, ...rows.slice(1)], 0, 1);
  });
  assert.notEqual(updated.key, next.key);
  assert.equal(updated.now.queue[0].starred, true);
  assert.equal(updated.now.queue[0].by, "Guest");
});

test("an older reply cannot overwrite an empty queue or carry it into a new session", async () => {
  const reads = new PlaybackReads();
  await reads.read(0, async () => report(rows));
  const pending = Promise.withResolvers();
  const late = reads.read(0, () => pending.promise);
  const cleared = await reads.read(0, async () => report([]));
  pending.resolve(report(null));
  assert.equal(await late, undefined);
  assert.deepEqual(cleared.now.queue, []);
  assert.equal((await reads.read(0, async () => report(null))).now.queue, cleared.now.queue);
  assert.equal((await reads.read(0, async () => ({ value: "null" }))).now, null);
  await reads.read(0, async (_, held) => {
    assert.equal(held, undefined);
    return report(rows);
  });
});
