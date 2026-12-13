import assert from "node:assert/strict";
import test from "node:test";
import { sortable } from "../src/ui/sortable.ts";

test("a completed drop cannot reset the next drag", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const classes = () => ({ add() {}, remove() {}, contains: () => false });
  const rows = [0, 1].map((at) => ({
    dataset: { at: String(at) }, isConnected: true, style: {}, classList: classes(),
    getBoundingClientRect: () => ({ top: at * 50, bottom: at * 50 + 50, height: 50 }),
    closest(selector) { return selector === "[data-row]" ? this : null; },
    setPointerCapture() {},
  }));
  const handlers = {};
  const list = {
    classList: classes(), querySelectorAll: () => rows,
    addEventListener(name, fn) { handlers[name] = fn; }, removeEventListener() {},
  };
  let changed;
  globalThis.document = { documentElement: { classList: classes() } };
  globalThis.MutationObserver = class {
    constructor(fn) { changed = fn; }
    observe() {}
    disconnect() {}
  };
  t.after(() => { delete globalThis.document; delete globalThis.MutationObserver; });
  const moves = [];
  const action = sortable(list, { whole: true, moved: (a, b) => moves.push([a, b]) });
  const drag = () => {
    handlers.pointerdown({ target: rows[0], button: 0, pointerType: "mouse", clientX: 0, clientY: 0 });
    handlers.pointermove({ clientX: 0, clientY: 55 });
  };
  drag();
  handlers.pointerup();
  t.mock.timers.tick(150);
  assert.deepEqual(moves, [[0, 1]]);
  assert.equal(rows[0].style.transform, "translateY(50px)");
  changed(); // A redraw with the old order must leave the rows where they landed.
  assert.equal(rows[0].style.transform, "translateY(50px)");
  rows.reverse();
  changed();
  assert.equal(rows[0].style.transform, "");
  drag();
  t.mock.timers.tick(1200);
  assert.equal(rows[0].style.transform, "translateY(55px)");
  action.destroy();
});
