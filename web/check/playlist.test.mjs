import assert from "node:assert/strict";
import test from "node:test";
import { playlistRows } from "../src/state/playlistRows.ts";

function fixture() {
  const reads = [], shown = [], queued = [];
  let opening = 0;
  const order = playlistRows((playlist, of, pick) => {
    const { promise, resolve } = Promise.withResolvers();
    reads.push({ playlist, of, pick, finish: (rows = of, order) => resolve({ of, rows, order }) });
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
  f.reads[0].finish();
  await first;
  const a = { id: "same", source: "one", title: "A" };
  const b = { id: "same", source: "two", title: "B" };
  const c = { title: "C" };
  const page = { profile: "A", playlist, songs: [b, c, a, a] };
  const refresh = f.load(page);
  const title = f.load(page, "title");
  const add = f.enqueue();
  assert.equal(f.reads[2].of, page.songs);
  assert.equal(f.reads[2].pick, "title");
  f.reads[2].finish([a, a, b, c]);
  await Promise.all([title, add]);
  f.reads[1].finish();
  await refresh;
  await f.enqueue();
  assert.deepEqual(f.shown.map((o) => o.rows), [["B", "A"], [a, a, b, c]]);
  assert.deepEqual(f.queued, Array(2).fill({ songs: [a, a, b, c], next: false, profile: "A" }));
});

test("adding while filling captures the source and sort even if another playlist opens first", async () => {
  const f = fixture();
  const chosen = f.load({ profile: "A", playlist, songs: ["first", "second"], filling: true }, "custom");
  const add = f.enqueue();
  const opened = f.load({ profile: "A", playlist: { ...playlist, source: "new" }, songs: ["new"] });
  assert.deepEqual(f.reads[0].playlist, playlist);
  assert.equal(f.reads[0].pick, "custom");
  f.reads[1].finish();
  await opened;
  f.reads[0].finish(["second", "first"], { name: "custom", reversed: true });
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
      f.reads[0].finish(["second", "first"], { name: "custom", reversed: true });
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
  f.reads[0].finish(["A", "B"]);
  await Promise.all([load, add]);
  assert.deepEqual(f.queued, [{ songs: ["A", "B"], next: false, profile: "A" }]);
});
