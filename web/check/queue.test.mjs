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

test("a changed queue brings only its new rows, over the ones held when it was asked", async () => {
  const reads = new PlaybackReads();
  const first = await reads.read(0, async () => report(rows));
  // A song put second in the list, played last but one; the rows after it moved down the list.
  const added = { index: 1, id: "new" };
  const change = { start: 1, end: 1, rows: [{ index: 0, id: "a", title: "Twice" }, added], order: [3, 0, 1, 2] };
  const slow = Promise.withResolvers();
  const late = reads.read(0, () => slow.promise);
  const next = await reads.read(0, async () => report(change));
  assert.deepEqual(next.now.queue, [{ ...rows[0], index: 3 }, rows[1], added, { ...rows[2], index: 2 }]);
  assert.notEqual(next.key, first.key);
  assert.equal(first.now.queue[0].index, 2, "the rows drawn before are left as they were");
  slow.resolve(report(change));
  assert.equal(await late, undefined, "answered late");
  // A row that stays where it was is the same one, so nothing draws it again.
  const cut = await reads.read(0, async () => report({ start: 2, end: 0, rows: [], order: [3, 0] }));
  assert.equal(cut.now.queue[0], next.now.queue[0]);
  assert.equal(cut.now.queue.length, 2);
  // Rows of an older library are not built on.
  assert.equal(await reads.read(1, async () => report(change)), undefined);
});
