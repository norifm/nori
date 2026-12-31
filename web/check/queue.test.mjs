import assert from "node:assert/strict";
import test from "node:test";
import { pack, unpack, same } from "../src/records.ts";
import { oneAtATime, PlaybackReads } from "../src/state/playback.ts";

test("worker records retain wide integers and survive transfer without sharing the next encode", () => {
  const song = { starredAt: 1_798_624_000_123, size: 2 ** 35 + 17, source: null };
  const bytes = pack({ ...song, omitted: undefined });
  const sent = structuredClone(bytes, { transfer: [bytes.buffer] });
  assert.equal(bytes.byteLength, 0);
  assert.deepEqual(unpack(pack([])), []);
  assert.deepEqual(unpack(sent), song);
  assert.equal(same({}, []), false);
  assert.equal(same([], new Uint8Array()), false);
  assert.ok(same([song, sent], [{ ...song }, sent.slice()]));
});

const rows = [
  { index: 2, id: "a", source: "other", title: "Another source" },
  { index: 0, id: "a", title: "Twice" },
  { index: 1, id: "a", title: "Twice" },
];
const report = (queue, positionMs = 0, current = 0) => ({ value: pack({ queue, positionMs, current }) });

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
  assert.ok(Number.isInteger(sought.key));
});

test("status reuses the acknowledged rows without putting them in the redraw key", async () => {
  const reads = new PlaybackReads();
  let sent;
  const first = await reads.read(0, async (request) => {
    sent = request;
    return report(rows);
  });
  assert.deepEqual(first.now.queue, rows);
  assert.equal(typeof first.key, "number");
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
  assert.equal((await reads.read(0, async () => ({ value: pack(null) }))).now, null);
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

test("a shuffle brings only where each row stood, two copies of a song each its own", async () => {
  const reads = new PlaybackReads();
  const first = await reads.read(0, async () => report(rows));
  // Both requests refer to the same snapshot. The second answer must not shuffle the first answer again.
  const shuffle = (ms) => reads.read(0, async () => report({ places: [2, 0, 1] }, ms));
  const [shuffled, later] = await Promise.all([shuffle(0), shuffle(500)]);
  const [other, firstCopy, secondCopy] = first.now.queue;
  for (const { now } of [shuffled, later]) {
    assert.deepEqual(now.queue.map((row) => row.index), [1, 2, 0]);
    assert.equal(now.queue[0], secondCopy);
    assert.equal(now.queue[1], other);
    assert.equal(now.queue[2], firstCopy);
  }
  assert.equal(later.now.positionMs, 500);
  assert.notEqual(shuffled.key, first.key);
  assert.deepEqual(first.now.queue, rows, "the rows drawn before are left as they were");
  // The next change is told from the rows as shuffled.
  const back = await reads.read(0, async () => report({ places: [1, 2, 0] }));
  assert.deepEqual(back.now.queue, rows);
  // Rows of an older library are not built on.
  assert.equal(await reads.read(1, async () => report({ places: [0, 1, 2] })), undefined);
});

test("reads asked for during one share the next, which starts after it and sees the last change", async () => {
  const under = [];
  const answers = [];
  let queue = 0;
  let shown;
  const refresh = oneAtATime(async () => {
    const answer = Promise.withResolvers();
    answers.push(answer);
    under.push(queue);
    const read = queue;
    await answer.promise;
    shown = read;
  });
  const first = refresh();
  // One asked for the moment the first is in, before the next starts, is not a third.
  const between = first.then(() => refresh());
  const later = [];
  for (queue = 1; queue < 8; queue++) later.push(refresh());
  queue = 8;
  later.push(refresh());
  assert.deepEqual(under, [0], "one at a time");
  answers[0].resolve();
  await first;
  assert.equal(shown, 0, "the first shows without waiting for the next");
  await new Promise(setImmediate);
  assert.deepEqual(under, [0, 8]);
  answers[1].resolve();
  await Promise.all([...later, between]);
  assert.equal(shown, 8);

  // One that fails fails those who asked for it, and no later one.
  const fails = refresh();
  const next = refresh();
  answers[2].reject(new Error("the worker stopped"));
  await assert.rejects(fails);
  await new Promise(setImmediate);
  answers[3].resolve();
  await next;
  const last = refresh();
  answers[4].resolve();
  await last;
  assert.equal(under.length, 5);
});
