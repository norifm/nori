import assert from "node:assert/strict";
import test from "node:test";
import { expansion, vinyl } from "../src/ui/launch.ts";

test("the launch mark keeps turning and growing through the handoff", () => {
  for (const [radius, reach] of [[32, 490], [34, 1200], [34, 2400]]) {
    let last = expansion(0, radius, reach);
    assert.deepEqual(last, { spin: 0, zoom: 1 });
    for (let frame = 1; frame <= 120; frame++) {
      const next = expansion(frame / 120, radius, reach);
      assert.ok(next.spin > last.spin && next.zoom >= last.zoom);
      last = next;
    }
    assert.ok(last.zoom * radius >= reach);
    for (const key of ["spin", "zoom"]) {
      const at = (t) => expansion(t, radius, reach)[key];
      const left = at(0.5) - at(0.4999);
      const right = at(0.5001) - at(0.5);
      assert.ok(Math.abs(left - right) < left * 0.01);
    }
  }
});

test("finishing at any point in the loader gives the same continuous lower arc before the split", () => {
  assert.equal(vinyl(0), vinyl(1335));
  const closed = vinyl(0, 0, 1);
  for (const ms of [0, 620, 880, 1180, 1334, 3420]) {
    assert.equal(vinyl(ms, 12, 1), closed);
  }
});
