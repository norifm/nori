import assert from "node:assert/strict";
import test from "node:test";
import { jamForHost, nativeJam, publicRelay } from "../src/state/jamLinks.ts";

const old = "https://sync.norifm.com";
const invite = (server) => "https://app.norifm.com/jam#s=" + encodeURIComponent(server) + "&k=Key_-&h=Host";

test("the public player accepts old invites and hands the current relay to installed apps", () => {
  for (const server of [old, old + "/", publicRelay]) {
    const link = invite(server);
    assert.ok(jamForHost(link, publicRelay, true));
    assert.equal(nativeJam(link), "nori://jam?s=https%3A%2F%2Fsync.nori.fm&k=Key_-&h=Host");
  }
});

test("automatic joins stay restricted to the configured relay", () => {
  for (const server of [old + "/private", old + ".example", old + ":8443", old + "@example.org", "http://sync.norifm.com"]) {
    assert.ok(!jamForHost(invite(server), publicRelay, true));
  }
  assert.ok(!jamForHost(invite(old) + "&s=other", publicRelay, true));
  assert.ok(!jamForHost(invite(old), publicRelay, false));
  const own = "https://music.example/nori/";
  assert.ok(jamForHost(invite(own), own.slice(0, -1), false));
  assert.ok(!jamForHost(invite(old), own, false));
  assert.equal(nativeJam(invite(own)), "nori://jam?s=https%3A%2F%2Fmusic.example%2Fnori%2F&k=Key_-&h=Host");
});
