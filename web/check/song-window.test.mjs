import assert from "node:assert/strict";
import test from "node:test";
import { songPositions } from "../src/ui/songWindow.svelte.ts";

test("a long list keeps keyboard targets in song order after scrolling away from focus", () => {
  assert.deepEqual(songPositions(60_000, 10_000, 10_004, 75),
    [0, 1, 74, 75, 76, 10_000, 10_001, 10_002, 10_003, 59_998, 59_999]);
});

test("filtering and refocusing never draw a missing or duplicate song", () => {
  assert.deepEqual(songPositions(1_000, 5_000, 5_060, 5_001), [0, 1, 998, 999]);
  assert.deepEqual(songPositions(1_000, 996, 1_040, 998), [0, 1, 996, 997, 998, 999]);
  assert.deepEqual(songPositions(1_000, -10, 4, 0), [0, 1, 2, 3, 998, 999]);
});
