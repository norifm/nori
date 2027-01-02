import assert from "node:assert/strict";
import test from "node:test";
import { pack } from "../src/records.ts";
import { PlaybackReads } from "../src/state/playback.ts";
import { leftOf, markPlaces, MARK } from "../src/ui/mixGraph.ts";

test("the outgoing mix clock keeps moving without redrawing the queue after takeover", async () => {
  const reads = new PlaybackReads();
  const pair = { from: 4, to: 5, live: true };
  const read = (mix, mixMs, current, queue = null) => reads.read(0, async () => ({
    value: pack({ queue, current, mix, mixMs, positionMs: current ? mixMs - 90_000 : mixMs }),
  }));
  const first = await read(pair, 92_000, 0, [{ id: "same" }, { id: "same" }]);
  const next = await read(pair, 93_000, 1);
  assert.notEqual(first.key, next.key);
  const later = await read(pair, 94_000, 1);
  assert.equal(next.key, later.key);
  assert.equal(later.now.mixMs, 94_000);
  assert.equal(later.now.positionMs, 4_000);
  assert.equal(first.now.queue, later.now.queue);
  const planned = await read({ from: 5, to: 6, live: false }, 0, 1);
  assert.notEqual(planned.key, later.key);
  assert.notEqual((await read(null, 0, 1)).key, planned.key);
});

test("the full graph reserves a quarter for each solo, and zoom follows the mix between its ends", () => {
  const view = { duration_ms: 10_000, cues: [0, 5000, 10000].map((at_ms) => ({ at_ms })) };
  const places = (zoom, at) => markPlaces(view, { width: 400, zoom, left: leftOf(zoom, at) });
  assert.deepEqual(places(0.5, 0), [100, 200, 300]);
  assert.deepEqual(places(0.5, 1), [100, 200, 300]);
  assert.deepEqual(places(4, 0.5), [null, 200, null]);
  assert.deepEqual(places(4, 0), [MARK + 2, null, null]);
  assert.deepEqual(places(4, 1), [null, null, 400 - MARK - 2]);
});

test("adjacent cues stay separately tappable at either edge", () => {
  const view = { duration_ms: 1000, cues: [0, 1, 999, 1000].map((at_ms) => ({ at_ms })) };
  const places = markPlaces(view, { width: 260, zoom: 1, left: 0 });
  assert.ok(places[0] >= MARK && places.at(-1) <= 260 - MARK);
  for (let i = 1; i < places.length; i++) assert.ok(places[i] - places[i - 1] >= 2 * MARK);
});
