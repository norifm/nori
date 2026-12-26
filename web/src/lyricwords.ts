// A sung lyric line cut into the pieces drawn one by one. Each piece is a box of its own, so a line only
// wraps as its plain text does if the cuts fall where a browser may break the text: after a space or a
// hyphen, around a dash, and between the letters of scripts written without spaces.

/** A piece drawn as one box, the space after it, and where both start and end in UTF-16 units. */
export type Piece = { word: string; space: string; from: number; to: number };

const LETTER = String.raw`\p{sc=Han}\p{sc=Hiragana}\p{sc=Katakana}\p{sc=Hangul}`;
/** What never starts a row: closing marks and the marks that repeat a letter. */
const CLOSING = String.raw`\p{Pe}\p{Pf}\p{M}、。，．！？：；…‥・々ゝゞヽヾ!?.,:;"'”’`;
const OPENING = String.raw`\p{Ps}\p{Pi}`;
const PIECE = new RegExp(
  String.raw`(?:[${OPENING}]*[${LETTER}ー][${CLOSING}]*` + // one letter with the marks that stay beside it
    String.raw`|—+` +
    String.raw`|(?:[^\s\-–—ー${LETTER}${OPENING}]|[${OPENING}](?![${OPENING}]*[ー${LETTER}])|[-–](?=\d))+[-–]*` + // a word, up to its hyphen
    String.raw`|-+(?!\d)|\S)(\s*)`,
  "gu",
);

export function pieces(text: string): Piece[] {
  const out: Piece[] = [];
  for (const m of text.matchAll(PIECE)) {
    const space = m[1];
    out.push({ word: m[0].slice(0, m[0].length - space.length), space, from: m.index, to: m.index + m[0].length });
  }
  return out;
}
