import assert from "node:assert/strict";
import test from "node:test";
import { followed, pieces, stretch } from "../src/ui/pieces.ts";

/** Every row a list's pieces stand for, once and in order. */
const covered = (list) => list.flatMap((p) => (p.gap ? Array.from({ length: p.gap }, (_, k) => p.at + k) : [p.at]));
const drawn = (list) => list.filter((p) => !p.gap).map((p) => p.at);
const upTo = (n) => Array.from({ length: n }, (_, i) => i);

test("a long list's gaps stand for every row not drawn, wherever it is scrolled", () => {
  for (const [from, to, kept] of [[0, 10, []], [40, 60, []], [90, 120, []], [200, 220, []], [40, 60, [3, 4, 50, 80, 99]], [40, 60, [99, 0, 0, -1, 100]]]) {
    const list = pieces(100, from, to, kept);
    assert.deepEqual(covered(list), upTo(100), `${from}-${to} with ${kept}`);
    const want = new Set([...upTo(100).filter((i) => i >= from && i < to), ...kept.filter((i) => i >= 0 && i < 100), 0, 1, 98, 99]);
    assert.deepEqual(drawn(list), [...want].sort((a, b) => a - b));
    assert.deepEqual(list.filter((p) => p.gap).map((p) => p.nth), upTo(list.filter((p) => p.gap).length), "each gap its own");
  }
  assert.deepEqual(pieces(0, 0, 64, [2]), []);
});

test("what is in sight is drawn with rows to spare on both sides", () => {
  for (const pitch of [44, 56, 230.4]) {
    for (let above = 0; above < 60000; above += 397) {
      const [from, to] = stretch(above, 800, pitch);
      assert.ok(from * pitch <= Math.max(0, above - 1344) && to * pitch >= above + 800 + 1344, `${from}-${to} of ${pitch} px at ${above}`);
      assert.ok((to - from) * pitch <= 800 + 2 * (1344 + 600), "and not many more than that");
    }
  }
  assert.deepEqual(stretch(-9000, 800, 56), [0, 0], "a list far below the screen draws none");
});

test("rows in sight are found again when others come in above them", () => {
  assert.deepEqual(followed(["a", "b", "c", "d"], ["a", "x", "y", "b", "c", "d"], 1, 3), [3, 4]);
  assert.deepEqual(followed(["a", "x", "y", "b", "c"], ["a", "b", "c"], 2, 5), [1, 2], "one of them gone");
  assert.deepEqual(followed(["a", "b", "c"], ["c", "b", "a"], 0, 3), [], "the order turned: the list stays, not its rows");
  assert.deepEqual(followed(["a", "b"], ["x", "a", "b"], -5, 9), [1, 2], "past both ends");
  assert.deepEqual(followed([], ["a"], 0, 9), []);
});
