import assert from "node:assert/strict";
import test from "node:test";
import { rowPlay } from "../src/state/songRows.ts";

const player = { play: (songs, index, shuffle, kind, id, source) => ({ songs, index, shuffle, kind, id, source }) };

test("Play in an open menu follows the song removed from Favorites", () => {
  const songs = [{ id: "a" }, { id: "b" }, { id: "c" }];
  const [a, b, c] = songs;
  const page = { songs };
  const play = rowPlay(player, page, 1);
  page.songs = [a, c];
  const played = play();
  assert.equal(played.songs[played.index], b);
  assert.equal(played.songs, songs);
  const reopened = rowPlay(player, page, 1)();
  assert.equal(reopened.songs[reopened.index], c);
});

test("a playlist menu keeps the selected copy and source", () => {
  const song = { id: "same" };
  const songs = [song, { id: "other" }, song];
  const page = { songs, kind: "Playlist", id: "p", source: "first" };
  const play = rowPlay(player, page, 2);
  page.songs = [song];
  page.source = "second";
  assert.deepEqual(play(), { songs, index: 2, shuffle: false, kind: "Playlist", id: "p", source: "first" });
});

test("a search menu plays only the original result after refresh", () => {
  const song = { id: "chosen" };
  const page = { songs: [{ id: "other" }, song], one: true, kind: "Search", id: "query" };
  const play = rowPlay(player, page, 1);
  page.songs = [];
  assert.deepEqual(play(), { songs: [song], index: 0, shuffle: false, kind: "Search", id: "query", source: undefined });
});
