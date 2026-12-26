import assert from "node:assert/strict";
import test from "node:test";
import { pieces } from "../src/lyricwords.ts";

const cut = (text) => pieces(text).map((p) => p.word);

test("a sung line is cut only where its plain text may wrap, its spaces outside the pieces", () => {
  assert.deepEqual(cut("What makes this fragile world go 'round?"), ["What", "makes", "this", "fragile", "world", "go", "'round?"]);
  assert.deepEqual(cut("A well-known (hey) 9-5—maybe"), ["A", "well-", "known", "(hey)", "9-5", "—", "maybe"]);
  assert.deepEqual(cut("君と「さよなら」だけ。Love"), ["君", "と", "「さ", "よ", "な", "ら」", "だ", "け。", "Love"]);
});

test("the pieces cover the whole line, in UTF-16 units", () => {
  for (const text of ["Hello  double spaced ", "好き(hello)だよ 😀 100%", "-yeah- “quote” …", "내가 그린 (「", "ฉันรักเธอ"]) {
    let at = 0;
    for (const p of pieces(text)) {
      assert.equal(p.from, at);
      assert.equal(text.slice(p.from, p.to), p.word + p.space);
      at = p.to;
    }
    assert.equal(at, text.length, text);
  }
});
