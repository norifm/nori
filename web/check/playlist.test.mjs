import assert from "node:assert/strict";
import test from "node:test";
import { playlistRows } from "../src/state/playlistRows.ts";

function fixture() {
  const reads = [], shown = [], queued = [];
  let opening = 0;
  const order = playlistRows((playlist, of, pick) => {
    const { promise, resolve } = Promise.withResolvers();
    reads.push({ playlist, of, pick, finish: (places) => resolve({ of, rows: places.map((i) => of[i]), order: { name: pick ?? "custom", reversed: pick === "custom" } }) });
    return promise;
  }, (result) => shown.push(result), {
    enqueue: (songs, next, profile) => queued.push({ songs, next, profile }),
    queuePlaylist: (playlist, profile, order) => queued.push({ playlist, profile, order }),
  }, () => opening);
  return { ...order, reads, shown, queued, switched: () => opening++ };
}

const playlist = { id: "p", source: "other" };

test("a choice during refresh sorts and queues the new rows even when the refresh answers last", async () => {
  const f = fixture();
  const first = f.load({ profile: "A", playlist, songs: ["B", "A"] });
  f.reads[0].finish([0, 1]);
  await first;
  const a = { id: "same", source: "one", title: "A" };
  const b = { id: "same", source: "two", title: "B" };
  const page = { profile: "A", playlist, songs: [b, { title: "C" }, a, a] };
  const refresh = f.load(page);
  const title = f.load(page, "title");
  const add = f.enqueue();
  assert.equal(f.reads[2].of, page.songs);
  f.reads[2].finish([2, 3, 0, 1]);
  await Promise.all([title, add]);
  f.reads[1].finish([0, 1, 2, 3]);
  await refresh;
  await f.enqueue();
  assert.equal(f.shown.length, 2);
  assert.deepEqual(f.shown.at(-1).rows, [a, a, b, page.songs[1]]);
  assert.deepEqual(f.queued, Array(2).fill({ songs: f.shown.at(-1).rows, next: false, profile: "A" }));
});

test("adding while filling captures the source and sort even if another playlist opens first", async () => {
  const f = fixture();
  const chosen = f.load({ profile: "A", playlist, songs: ["first", "second"], filling: true }, "custom");
  const add = f.enqueue();
  const opened = f.load({ profile: "A", playlist: { ...playlist, source: "new" }, songs: ["new"] });
  f.reads[1].finish([0]);
  await opened;
  f.reads[0].finish([1, 0]);
  await Promise.all([chosen, add]);
  assert.deepEqual(f.shown.map((o) => o.rows), [["new"]]);
  assert.deepEqual(f.queued, [{ playlist, profile: "A", order: { name: "custom", reversed: true } }]);
});

test("an append waiting for the order belongs to one opening, even if its profile reopens", async () => {
  for (const filling of [false, true]) {
    for (const back of [false, true]) {
      const f = fixture();
      const load = f.load({ profile: "A", playlist, songs: ["first", "second"], filling }, "custom");
      const add = f.enqueue();
      await f.load();
      f.switched();
      if (back) f.switched();
      f.reads[0].finish([1, 0]);
      await Promise.all([load, add]);
      assert.deepEqual(f.queued, []);
    }
  }
});

test("leaving the page in the same profile keeps a pending append", async () => {
  const f = fixture();
  const load = f.load({ profile: "A", playlist, songs: ["B", "A"], filling: false }, "title");
  const add = f.enqueue();
  await f.load();
  f.reads[0].finish([1, 0]);
  await Promise.all([load, add]);
  assert.deepEqual(f.queued, [{ songs: ["A", "B"], next: false, profile: "A" }]);
});
