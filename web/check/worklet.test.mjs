import assert from "node:assert/strict";
import { after, before, test } from "node:test";

const rate = 48000;
let Out;

// Load the same module as AudioWorklet, including the plugin imports.
before(async () => {
  globalThis.sampleRate = rate;
  globalThis.AudioWorkletProcessor = class { port = {}; };
  globalThis.registerProcessor = (name, processor) => {
    assert.equal(name, "nori-out");
    Out = processor;
  };
  await import("../src/worklet.ts");
});

after(() => {
  for (const key of ["sampleRate", "AudioWorkletProcessor", "registerProcessor", "currentTime", "currentFrame", "noriStages"]) delete globalThis[key];
});

function soundCard(diagnostics) {
  const card = new Out(diagnostics === undefined ? undefined : { processorOptions: { diagnostics } });
  const reports = [];
  const worker = { postMessage: (data) => reports.push(structuredClone(data)) };
  const send = (data) => worker.onmessage({ data });
  card.port.onmessage({ data: worker });
  let frame = 0;
  const block = (at = frame) => {
    globalThis.currentFrame = at;
    globalThis.currentTime = at / rate;
    const out = [new Float32Array(128), new Float32Array(128)];
    assert.equal(card.process([], [out]), true);
    frame = at + out[0].length;
    return out;
  };
  return { card, reports, send, block };
}

async function listen(diagnostics) {
  const { card, reports, send, block } = soundCard(diagnostics);
  const configured = Promise.withResolvers();
  card.port.postMessage = ({ error }) => configured.reject(new Error(error));
  globalThis.noriStages = {
    balance: () => ({
      soundStage: {
        configure: configured.resolve,
        process: (samples) => samples.map((v, i) => i < samples.length / 2 ? v / 2 : -v),
      },
    }),
  };
  card.port.onmessage({ data: { stages: [{ id: "balance", cores: {}, numbers: [] }] } });
  await configured.promise;
  delete globalThis.noriStages;

  // Flush before the first sound, then drain a mono chunk with a 25 ms gap and a one-frame tail.
  send({ do: "flush" });
  block();
  send({ do: "resume" });
  send({ held: false });
  send({ pcm: new Float32Array(4097).fill(0.5).fill(0, 2400, 3600), channels: 1 });
  const blocks = [];
  for (let at = 0; at < 4097; at += 128) blocks.push(block(rate + at));
  send({ diagnose: true });
  const { heard } = reports.pop();
  return { blocks, reports, heard };
}

test("only an automated check measures samples, from the first frame through the last stage", async () => {
  const normal = await listen(false);
  const check = await listen(true);
  assert.deepEqual(normal.blocks, check.blocks);
  assert.deepEqual(normal.reports, check.reports);
  // The flush, the first block and running out: the reports between come half a second apart.
  assert.deepEqual(normal.reports.map((r) => r.played), [0, 128, 4097]);
  assert.deepEqual(normal.reports[0].flushed, { dropped: 0, flushes: 1 });
  assert.equal(normal.blocks.at(-1)[0][0], 0.25);
  assert.equal(normal.blocks.at(-1)[1][0], -0.5);
  assert.equal(normal.blocks.at(-1)[1][1], 0);
  for (const { heard } of [normal, check]) {
    assert.equal(heard.played, 4097);
    assert.equal(heard.dry, 1);
    assert.deepEqual(heard.dryAt, [0.085]);
  }
  assert.equal(check.heard.peak, 0.5);
  assert.equal(check.heard.freshAt, 1);
  assert.equal(check.heard.lastLoud, 1 + 4096 / rate);
  assert.equal(check.heard.soundAt, 1 + 3600 / rate);
  assert.deepEqual(check.heard.silences, [[0.05, 25]]);
  assert.equal(check.heard.staged, 4097);
  assert.ok(check.heard.moved > 1);
  assert.deepEqual(check.heard.stagedPeak, [0.25, 0.5]);
  assert.equal(normal.heard.peak, 0);
  assert.equal(normal.heard.freshAt, 0);
  assert.equal(normal.heard.lastLoud, 0);
  assert.deepEqual(normal.heard.silences, []);
  assert.equal(normal.heard.staged, 0);
  assert.equal(normal.heard.moved, 0);
  assert.deepEqual(normal.heard.stagedPeak, [0, 0]);
});

test("the worker is told twice a second what was played, and again when the music goes on", () => {
  const { reports, send, block } = soundCard();
  const play = (seconds) => {
    for (let at = 0; at < seconds * rate; at += 128) block();
  };
  send({ do: "resume" });
  send({ pcm: new Float32Array(20 * rate).fill(0.5), channels: 2 });
  play(4.1);
  assert.equal(reports.length, 9);
  assert.equal(reports[0].played, 128);
  for (const [i, report] of reports.entries()) {
    assert.equal(report.frame, report.played);
    assert.equal(report.starts, i === 0);
    if (i > 0) {
      const elapsed = report.frame - reports[i - 1].frame;
      assert.ok(elapsed >= rate / 2 && elapsed < rate / 2 + 128, `report after ${elapsed} frames`);
    }
  }
  send({ do: "pause" });
  play(1);
  const paused = reports.at(-1).played;
  assert.equal(reports.length, 10, "where it stopped, and then nothing");
  send({ do: "resume" });
  play(0.1);
  assert.deepEqual(reports.slice(10).map((r) => r.played), [paused + 128]);
  assert.equal(reports.at(-1).starts, true);
});

test("a flush accounts for the samples it discards and the short final chunk plays on its own", () => {
  const { send, block, reports } = soundCard();
  send({ do: "resume" });
  send({ held: false });
  send({ pcm: new Float32Array(5000 * 2).fill(0.5), channels: 2 });
  const heard = [];
  for (let i = 0; i < 8; i++) heard.push(...block()[0]);
  send({ do: "flush" });
  for (let i = 0; i < 8; i++) heard.push(...block()[0]);
  // Count the actual nonzero frames, including the fade, without assuming its shape.
  const played = heard.filter((v) => v > 0).length;
  assert.ok(played > 8 * 128 && played < heard.length);
  assert.equal(reports.at(-1).played, played);
  assert.deepEqual(reports.at(-1).flushed, { dropped: 5000 - played, flushes: 1 });

  // Less than a block remains after a seek near the end. Once held, no more is coming.
  send({ pcm: new Float32Array(63).fill(-0.5), channels: 1 });
  assert.ok(block().every((channel) => channel.every((v) => v === 0)));
  send({ held: true });
  for (const channel of block()) {
    assert.ok(channel.slice(0, 63).every((v) => v < 0));
    assert.ok(channel.slice(63).every((v) => v === 0));
  }
  send({ diagnose: true });
  assert.equal(reports.at(-1).heard.played, played + 63);
  assert.equal(reports.at(-1).heard.dry, 0);
});

test("a seek fades in the new music without bringing the old music back", () => {
  const { send, block, reports } = soundCard();
  const render = (ms) => {
    const heard = [];
    while (heard.length < ms * rate / 1000) heard.push(...block()[0]);
    return heard;
  };
  send({ do: "resume" });
  send({ held: false });
  send({ pcm: new Float32Array(rate).fill(1), channels: 1 });
  assert.equal(render(100).at(-1), 1);
  send({ do: "ramp", from: null, to: 0, ms: 150 });
  assert.equal(render(150).at(-1), 0);

  // At the bottom of the dip the engine sends the flush and the fade up together.
  send({ do: "flush" });
  send({ do: "ramp", from: null, to: 1, ms: 150 });
  assert.equal(Math.max(...render(15)), 0, "the old music stays silent until dropped");
  assert.ok(reports.at(-1).flushed.dropped > 0);
  send({ pcm: new Float32Array(rate).fill(-1), channels: 1 });
  const fresh = render(150);
  assert.equal(fresh[rate * 0.075 - 1], -0.5);
  assert.equal(fresh.at(-1), -1);
});

test("a steady block sounds as one whose fades have just ended", () => {
  const { send, block } = soundCard();
  const pcm = Float32Array.from({ length: 2 * rate }, (_, i) => Math.sin(i / 7) * (i % 2 ? 0.3 : 0.9));
  send({ do: "resume" });
  send({ do: "volume", level: 0.5 });
  // Chunks that end inside a block.
  for (let at = 0; at < pcm.length; at += 6002) send({ pcm: pcm.slice(at, at + 6002), channels: 2 });
  const heard = [];
  for (let at = 0; at + 128 <= rate; at += 128) {
    const out = block();
    for (let i = 0; i < 128; i++) heard.push(out[0][i], out[1][i]);
  }
  // Past the 30 ms the edge and the volume take to settle.
  for (let i = 2 * 0.04 * rate; i < heard.length; i++) assert.equal(heard[i], Math.fround(pcm[i] * 0.5));
});

test("told when to start, the music plays from that very frame, and what comes too late is passed over", () => {
  for (const late of [0, 300]) {
    const { send, block, reports } = soundCard();
    const heard = [];
    const from = 1000 - late;
    // The block the order comes in is already past its frame when it is late.
    while (late > 0 && heard.length < 1000) heard.push(...block()[0]);
    const first = late > 0 ? heard.length : from;
    send({ do: "resume", at: from });
    // A ramp of values that tell their own place; the edge opens over the first of them.
    send({ pcm: Float32Array.from({ length: rate }, (_, i) => 0.1 + i / rate / 2), channels: 1 });
    while (heard.length < 12_000) heard.push(...block()[0]);
    assert.ok(heard.slice(0, first).every((v) => v === 0), "silent until then");
    assert.ok(heard[first] > 0, "the first frame due sounds");
    const at = 10_000;
    assert.ok(Math.abs(heard[at] - (0.1 + (at - from) / rate / 2)) < 1e-6, "the frame due then");
    const { played, frame, runs } = reports.at(-1);
    assert.deepEqual([frame - played, runs], [from, true]);
  }
});
