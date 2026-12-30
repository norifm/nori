import assert from "node:assert/strict";
import test from "node:test";
import { sortable } from "../src/ui/sortable.ts";

function fixture(t, reduced = false, edgeScroll, answer = () => {}) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const classes = () => ({ add() {}, remove() {}, contains: () => false });
  const rows = [0, 1].map((at) => ({
    dataset: { at: String(at) }, isConnected: true, style: {}, classList: classes(),
    getBoundingClientRect: () => ({ top: at * 50, bottom: at * 50 + 50, height: 50 }),
    closest(selector) { return selector === "[data-row]" ? this : null; },
    setPointerCapture() {},
    hasAttribute(name) { return name === "data-row"; },
  }));
  const handlers = {};
  const list = {
    classList: classes(), querySelectorAll: () => rows,
    closest: () => ({ scrollTop: 0, getBoundingClientRect: () => ({ top: 0, bottom: 180 }) }),
    addEventListener(name, fn) { handlers[name] = fn; }, removeEventListener() {},
  };
  let changed;
  globalThis.document = { documentElement: { classList: { contains: (name) => reduced && name === "still" } } };
  globalThis.MutationObserver = class {
    constructor(fn) { changed = fn; }
    observe() {}
    disconnect() {}
  };
  t.after(() => { delete globalThis.document; delete globalThis.MutationObserver; });
  const moves = [];
  const action = sortable(list, { whole: true, edgeScroll, moved: (a, b) => (moves.push([a, b]), answer()) });
  t.after(() => action.destroy());
  const down = (row, pointerType = "mouse") => handlers.pointerdown({ pointerId: 1, target: row, button: 0, pointerType, clientX: 0, clientY: 0 });
  const move = (clientY) => handlers.pointermove({ pointerId: 1, clientX: 0, clientY });
  const up = (pointerId = 1) => handlers.pointerup({ pointerId });
  const cancel = (pointerId = 1) => handlers.pointercancel({ pointerId });
  return { rows, moves, down, move, up, cancel, changed: () => changed() };
}

test("a completed drop cannot reset the next drag", (t) => {
  const { rows, moves, down, move, up, changed } = fixture(t);
  const drag = () => {
    down(rows[0]);
    move(55);
  };
  drag();
  up();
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
});

test("scrolling cancels a touch hold, and reversing a held drag puts both rows back", (t) => {
  const { rows, moves, down, move, up } = fixture(t);
  down(rows[1], "touch");
  move(-20);
  t.mock.timers.tick(500);
  move(-60);
  up();
  assert.ok(rows.every((row) => !row.style.transform));

  down(rows[1], "touch");
  t.mock.timers.tick(500);
  move(-60);
  assert.equal(rows[0].style.transform, "translateY(50px)");
  assert.equal(rows[1].style.transform, "translateY(-60px)");
  move(-10);
  assert.equal(rows[0].style.transform, "");
  up();
  t.mock.timers.tick(1500);
  assert.equal(rows[1].style.transform, "");
  assert.deepEqual(moves, []);
});

test("reduced motion moves immediately and a rejected drop releases both rows", (t) => {
  const { rows, moves, down, move, up } = fixture(t, true);
  down(rows[0]);
  move(60);
  up();
  t.mock.timers.tick(0);
  assert.deepEqual(moves, [[0, 1]]);
  assert.ok(rows.every((row) => row.style.transition === "none"));
  assert.equal(rows[0].style.transform, "translateY(50px)");
  t.mock.timers.tick(1200);
  assert.ok(rows.every((row) => row.style.transform === ""));
  down(rows[1]);
  move(-60);
  assert.equal(rows[1].style.transform, "translateY(-60px)");
});

test("a dropped row waits for a slow server, and goes back only when the move fails", async (t) => {
  let answer;
  const { rows, moves, down, move, up, changed } = fixture(t, false, undefined, () => new Promise((resolve, reject) => (answer = { resolve, reject })));
  const drop = () => {
    down(rows[0]);
    move(60);
    up();
    t.mock.timers.tick(150);
  };
  const settled = () => new Promise((resolve) => setImmediate(resolve));
  drop();
  t.mock.timers.tick(60_000);
  assert.equal(rows[0].style.transform, "translateY(50px)", "however long it takes");
  answer.resolve(true);
  await settled();
  t.mock.timers.tick(1500);
  assert.equal(rows[0].style.transform, "translateY(50px)", "until the list was read again");
  rows.reverse();
  changed();
  assert.ok(rows.every((row) => !row.style.transform));
  for (const fail of ["resolve", "reject"]) {
    drop();
    answer[fail](false);
    await settled();
    assert.ok(rows.every((row) => !row.style.transform), fail);
  }
  assert.equal(moves.length, 3);
});

test("only the pointer holding a song can drop or cancel it", (t) => {
  const { rows, moves, down, move, up, cancel } = fixture(t);
  down(rows[0]);
  move(60);
  up(2);
  cancel(2);
  assert.equal(rows[0].style.transform, "translateY(60px)");
  cancel();
  up();
  t.mock.timers.tick(1500);
  assert.ok(rows.every((row) => row.style.transform === ""));
  assert.deepEqual(moves, []);
});

test("the bottom tab bar leaves the top of a phone playlist available for dragging", (t) => {
  const { rows, moves, down, move, up } = fixture(t, false, "page");
  document.querySelector = (selector) => {
    if (selector === "#nav") return { getBoundingClientRect: () => ({ top: 100, bottom: 180 }) };
    if (selector.includes(".dock")) return { getBoundingClientRect: () => ({ top: 100, bottom: 180 }) };
    return null;
  };
  down(rows[1]);
  move(-60);
  up();
  t.mock.timers.tick(150);
  assert.deepEqual(moves, [[1, 0]]);
});

test("a song already played goes back after the one playing, or home", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const classes = () => ({ add() {}, remove() {}, contains: () => false });
  // Rows of 50 px. Row 2 plays, a card of 60 px over it and a caption of 30 px under it.
  const tops = [0, 50, 160, 240, 290];
  const row = (at) => ({
    dataset: { at: String(at) }, isConnected: true, style: {}, classList: classes(),
    getBoundingClientRect: () => ({ top: tops[at], bottom: tops[at] + 50, height: 50 }),
    closest(selector) { return selector === "[data-row]" ? this : null; },
    setPointerCapture() {},
    hasAttribute: (name) => name === "data-row",
  });
  const rides = [60, 30].map((height) => ({ style: {}, getBoundingClientRect: () => ({ height }) }));
  for (const long of [false, true]) {
    const rows = tops.map((_, at) => row(at));
    const handlers = {};
    const list = {
      classList: classes(), scrollTop: 0, clientHeight: 1000, scrollHeight: 1000,
      querySelectorAll: (s) => (s === "[data-rides]" ? rides : rows),
      querySelector: (s) => rows[Number(/data-at="(\d+)"/.exec(s)[1])],
      getBoundingClientRect: () => ({ top: 0, bottom: 1000, height: 1000 }),
      addEventListener(name, fn) { handlers[name] = fn; }, removeEventListener() {},
    };
    globalThis.document = { documentElement: { classList: { contains: () => false } } };
    globalThis.MutationObserver = class { observe() {} disconnect() {} };
    const moves = [];
    const action = sortable(list, {
      whole: true, edgeScroll: true, moved: (a, b) => moves.push([a, b]), long: () => (long ? { first: 0, count: 5 } : null),
      fixed: () => ({ at: 2, row: rows[2], over: rides[0], under: rides[1] }),
    });
    const drag = (from, by, drop = true) => {
      const y = tops[from] + 25;
      handlers.pointerdown({ pointerId: 1, target: rows[from], button: 0, pointerType: "mouse", clientX: 0, clientY: y });
      handlers.pointermove({ pointerId: 1, clientX: 0, clientY: y + Math.sign(by) * 5 });
      handlers.pointermove({ pointerId: 1, clientX: 0, clientY: y + by });
      const drawn = [...rows, ...rides].map((r) => r.style.transform ?? "");
      if (drop) handlers.pointerup({ pointerId: 1 });
      t.mock.timers.tick(150);
      const landed = rows[from].style.transform;
      t.mock.timers.tick(1500);
      return { drawn, landed };
    };
    drag(0, 60);
    assert.deepEqual(moves, [], "not among the songs played");
    drag(2, 100);
    assert.deepEqual(moves, [], "nor the one playing");
    const up = "translateY(-50px)";
    const next = drag(0, 200);
    assert.deepEqual(moves.pop(), [0, 2], "into the place of the one playing, which moves up");
    assert.deepEqual(next.drawn.slice(1), [up, up, "", "", up, up]);
    assert.equal(next.landed, "translateY(190px)", "under the caption, where the row after it ends up below");
    assert.equal(drag(1, 190).landed, "translateY(190px)");
    assert.deepEqual(moves.pop(), [1, 3]);
    drag(4, -280);
    assert.deepEqual(moves.pop(), [4, 3], "a song to come stays after the one playing");
    action.destroy();
  }
  delete globalThis.document;
  delete globalThis.MutationObserver;
});

test("a row of a long list is dragged past rows drawn only as it comes to them", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const classes = () => ({ add() {}, remove() {}, contains: () => false });
  const area = { scrollTop: 5000 };
  // A thousand rows of 50 px, of which a few are drawn.
  const made = (at) => ({
    dataset: { at: String(at) }, isConnected: true, style: {}, classList: classes(),
    getBoundingClientRect: () => ({ top: at * 50 - area.scrollTop, bottom: at * 50 + 50 - area.scrollTop, height: 50 }),
    closest(selector) { return selector === "[data-row]" ? this : null; },
    setPointerCapture() {},
    hasAttribute: (name) => name === "data-row",
  });
  let rows = [99, 100, 101, 102].map(made);
  const handlers = {};
  const watching = new Set();
  const list = {
    classList: classes(), querySelectorAll: () => rows,
    querySelector: (selector) => rows.find((r) => selector.includes(`"${r.dataset.at}"`)) ?? null,
    get scrollTop() { return area.scrollTop; },
    set scrollTop(y) { area.scrollTop = y; },
    clientHeight: 200, scrollHeight: 50000,
    getBoundingClientRect: () => ({ top: 0, bottom: 200, height: 200 }),
    addEventListener(name, fn) { handlers[name] = fn; }, removeEventListener() {},
  };
  globalThis.document = { documentElement: { classList: { contains: () => false } } };
  globalThis.requestAnimationFrame = () => 1;
  globalThis.cancelAnimationFrame = () => {};
  globalThis.MutationObserver = class {
    constructor(fn) { this.fn = fn; }
    observe() { watching.add(this); }
    disconnect() { watching.delete(this); }
  };
  const redrawn = () => [...watching].forEach((w) => w.fn());
  t.after(() => { for (const name of ["document", "MutationObserver", "requestAnimationFrame", "cancelAnimationFrame"]) delete globalThis[name]; });
  const [moves, holds] = [[], []];
  const action = sortable(list, { whole: true, edgeScroll: true, moved: (a, b) => moves.push([a, b]), long: () => ({ first: 40, count: 960 }), hold: (at) => holds.push(at) });
  t.after(() => action.destroy());
  const taken = rows[1];
  handlers.pointerdown({ pointerId: 1, target: taken, button: 0, pointerType: "mouse", clientX: 0, clientY: 25 });
  handlers.pointermove({ pointerId: 1, clientX: 0, clientY: 80 });
  assert.deepEqual(holds, [100], "the list keeps the row held");
  assert.deepEqual(rows.map((r) => r.style.transform ?? ""), ["", "translateY(55px)", "translateY(-50px)", ""]);

  // The list scrolls three rows on under the pointer and draws the next ones; the one held stays.
  area.scrollTop += 150;
  rows = [taken, rows[3], made(103), made(104), made(105)];
  redrawn();
  handlers.pointermove({ pointerId: 1, clientX: 0, clientY: 81 });
  redrawn();
  assert.equal(taken.style.transform, "translateY(206px)");
  assert.deepEqual(rows.slice(1).map((r) => r.style.transform), ["translateY(-50px)", "translateY(-50px)", "translateY(-50px)", ""]);

  handlers.pointerup({ pointerId: 1 });
  t.mock.timers.tick(150);
  assert.deepEqual(moves, [[100, 104]]);
  assert.ok(taken.style.transform, "it waits in its slot for the new order");
  taken.dataset.at = "104";
  redrawn();
  assert.equal(taken.style.transform, "");
  assert.deepEqual([holds.at(-1), watching.size], [null, 0], "and is let go");
});
