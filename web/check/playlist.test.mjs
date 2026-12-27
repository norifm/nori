import assert from "node:assert/strict";
import test from "node:test";
import { playlistRows } from "../src/state/playlistRows.ts";

function fixture() {
  const reads = [], shown = [], queued = [];
  const order = playlistRows((playlist, of, pick) => {
    const { promise, resolve } = Promise.withResolvers();
    reads.push({ playlist, of, pick, finish: (places) => resolve({ of, rows: places.map((i) => of[i]), order: { name: pick ?? "custom", reversed: pick === "custom" } }) });
    return promise;
  }, (result) => shown.push(result), {
    enqueue: (songs, next) => queued.push({ songs, next }),
    queuePlaylist: (playlist, order) => queued.push({ playlist, order }),
  });
  return { ...order, reads, shown, queued };
}

const playlist = { id: "p", source: "other" };

test("a choice during refresh sorts and queues the new rows even when the refresh answers last", async () => {
  const f = fixture();
  const first = f.load({ playlist, songs: ["B", "A"] });
  f.reads[0].finish([0, 1]);
  await first;
  const a = { id: "same", source: "one", title: "A" };
  const b = { id: "same", source: "two", title: "B" };
  const page = { playlist, songs: [b, { title: "C" }, a, a] };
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
  assert.deepEqual(f.queued, Array(2).fill({ songs: f.shown.at(-1).rows, next: false }));
});

test("adding while filling captures the source and sort even if another playlist opens first", async () => {
  const f = fixture();
  const chosen = f.load({ playlist, songs: ["first", "second"], filling: true }, "custom");
  const add = f.enqueue();
  const opened = f.load({ playlist: { ...playlist, source: "new" }, songs: ["new"] });
  f.reads[1].finish([0]);
  await opened;
  f.reads[0].finish([1, 0]);
  await Promise.all([chosen, add]);
  assert.deepEqual(f.shown.map((o) => o.rows), [["new"]]);
  assert.deepEqual(f.queued, [{ playlist, order: { name: "custom", reversed: true } }]);
});
