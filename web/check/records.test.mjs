import assert from "node:assert/strict";
import test from "node:test";
import { pack, unpack } from "../src/records.ts";

test("named record matches crates/pack/src/tests.rs", () => {
  const song = { id: 256, name: "音" };
  const bytes = Uint8Array.of(0x82, 0xa2, 105, 100, 0xcd, 1, 0, 0xa4, 110, 97, 109, 101, 0xa3, 0xe9, 0x9f, 0xb3);
  assert.deepEqual(pack(song), bytes);
  assert.deepEqual(unpack(bytes), song);
  for (let n = 0; n < bytes.length; n++) assert.throws(() => unpack(bytes.subarray(0, n)));
});

test("integer widths and floating point markers", () => {
  for (const [tag, ...values] of [
    [0xcc, 128, 255], [0xcd, 256, 65535], [0xce, 65536, 2 ** 32 - 1],
    [0xcf, 2 ** 32, Number.MAX_SAFE_INTEGER], [0xd0, -33, -128], [0xd1, -129, -32768],
    [0xd2, -32769, -(2 ** 31)], [0xd3, -(2 ** 31) - 1, Number.MIN_SAFE_INTEGER],
    [0xcb, 0.125, -2.25, Infinity, -Infinity, NaN, 2 ** 53],
  ]) for (const n of values) {
    assert.equal(pack(n)[0], tag);
    assert.equal(unpack(pack(n)), n);
  }
  assert.deepEqual([...pack([-32, 0, 127])], [0x93, 0xe0, 0, 127]);
  assert.equal(unpack(Uint8Array.of(0xca, 0x3f, 0, 0, 0)), 0.5);
  for (const tag of [0xcf, 0xd3]) assert.throws(() => unpack(Uint8Array.of(tag, 0, 32, 0, 0, 0, 0, 0, 0)));
});

test("UTF-8 lengths use bytes, preserving BOM and paired surrogates", () => {
  for (const n of [0, 1, 31, 32, 255, 256, 65535, 65536]) {
    for (const s of ["a".repeat(n), "a".repeat(n) + "音", "🎵".repeat(n), "\ufeffŁódź"]) {
      const size = Buffer.byteLength(s);
      const bytes = pack([s, true]);
      assert.equal(bytes.length, size + 2 + (size < 32 ? 1 : size < 256 ? 2 : size < 65536 ? 3 : 5));
      assert.deepEqual(unpack(bytes), [s, true]);
    }
  }
  assert.equal(unpack(pack("\ud800")), "\ufffd");
});

test("binary views honor both offsets and return independently transferable packets", () => {
  for (const n of [0, 1, 255, 256, 65535, 65536]) {
    const data = new Uint8Array(n + 4).fill(17);
    data[0] = 9;
    for (const view of [data.subarray(2, n + 2), new DataView(data.buffer, 2, n)]) {
      const packet = pack(view);
      assert.equal(packet.buffer.byteLength, packet.length);
      assert.equal(packet.length, n + (n < 256 ? 2 : n < 65536 ? 3 : 5));
      const sent = structuredClone(packet, { transfer: [packet.buffer] });
      const padded = new Uint8Array(sent.length + 4);
      padded.set(sent, 3);
      assert.deepEqual(unpack(padded.subarray(3, -1)), data.subarray(2, n + 2));
    }
  }
});

test("array and map widths, optional fields and missing array elements", () => {
  for (const n of [0, 15, 16, 65535, 65536]) {
    const array = Array(n).fill(null);
    const record = Object.fromEntries(array.map((v, i) => [i, v]));
    assert.deepEqual(unpack(pack(array)), array);
    assert.deepEqual(unpack(pack({ ...record, omitted: undefined })), record);
  }
  assert.deepEqual(unpack(pack([undefined, , { a: undefined, b: null }])), [null, null, { b: null }]);
  assert.deepEqual(unpack(pack({ constructor: 1, toString: false })), { constructor: 1, toString: false });
});

test("reject malformed, unsupported, oversized, unsafe or trailing data", () => {
  for (const bytes of [[], [0xc1], [0xd4, 1, 2], [0xa1, 0xff], [0xa2, 0xc0, 0x80], [0xc4, 2, 0],
    [0x81, 0x90, 1], [0x81, 0xc0, 1], [1, 2], [0xcb, 0], ...[0xdb, 0xc6, 0xdd, 0xdf].map(tag => [tag, 255, 255, 255, 255])]) {
    assert.throws(() => unpack(Uint8Array.from(bytes)));
  }
  assert.throws(() => unpack(pack({ ["__proto__"]: { polluted: true } })));
  assert.throws(() => unpack(Uint8Array.of(...Array(128).fill(0x91), 0)));
  const cycle = [];
  cycle.push(cycle);
  assert.throws(() => pack(cycle), /deep/);
  assert.throws(() => pack(1n));
  assert.deepEqual(unpack(pack({ ok: true })), { ok: true });
});

test("widening a UTF-8 header preserves the first payload bytes in keys and values", () => {
  for (const n of [11, 86, 21846]) {
    const s = "音".repeat(n);
    assert.deepEqual(unpack(pack([{ [s]: s }, 42])), [{ [s]: s }, 42]);
  }
});

test("getters may pack nested packets and omit fields across a header boundary", () => {
  let calls = 0;
  const fields = Object.fromEntries(Array.from({ length: 15 }, (_, i) => ["k" + i, i]));
  const bytes = pack([{
    ...fields,
    get omitted() {
      calls++;
      assert.deepEqual(unpack(pack({ nested: true })), { nested: true });
      return undefined;
    },
  }, "tail"]);
  assert.equal(calls, 1);
  assert.deepEqual(unpack(bytes), [fields, "tail"]);
});

test("cached keys require a full match and malformed UTF-8 still fails", () => {
  const record = { abcde: 1, axcye: 2, ["\ufeff" + "x".repeat(64)]: 3 };
  assert.deepEqual(unpack(pack(record)), record);
  for (const bad of [[0xed, 0xa0, 0x80], [0xf4, 0x90, 0x80, 0x80], [0xe2, 0x82]]) {
    const key = [97, ...bad, 101];
    assert.throws(() => unpack(Uint8Array.of(0x81, 0xa0 + key.length, ...key, 1)));
  }
  assert.deepEqual(unpack(pack(record)), record);
});

test("nested binary views and truncated records respect the packet boundary", () => {
  const view = new Uint16Array([0xffff, 0, 0xffff]).subarray(1, 2);
  const bytes = pack({ data: view, tail: [true, 3.5] });
  assert.deepEqual(unpack(bytes), { data: Uint8Array.of(0, 0), tail: [true, 3.5] });
  for (let i = 0; i < bytes.length; i++) assert.throws(() => unpack(bytes.subarray(0, i)));
});
