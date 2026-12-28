import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import test from "node:test";
import { runInNewContext } from "node:vm";

const rate = 48000;
const source = readFileSync(new URL("../src/worklet.ts", import.meta.url), "utf8");
const worklet = stripTypeScriptTypes(source.replace('import { wasi } from "./plugins/wasi";', ""));

async function listen(diagnostics) {
  let Out;
  const scope = {
    sampleRate: rate,
    currentTime: 0,
    currentFrame: 0,
    AudioWorkletProcessor: class { port = {}; },
    registerProcessor: (_, processor) => { Out = processor; },
    wasi: () => ({}),
    noriStages: {
      balance: () => ({
        soundStage: {
          configure() {},
          process: (samples) => samples.map((v, i) => i < samples.length / 2 ? v / 2 : -v),
        },
      }),
    },
  };
  runInNewContext(worklet, scope);
  const card = new Out({ processorOptions: { diagnostics } });
  const reports = [];
  const worker = { postMessage: (data) => reports.push(structuredClone(data)) };
  const send = (data) => worker.onmessage({ data });
  card.port.onmessage({ data: worker });
  card.port.onmessage({ data: { stages: [{ id: "balance", cores: {}, numbers: [] }] } });
  await new Promise(setImmediate);

  // Flush before the first sound, then drain a mono chunk with a 25 ms gap and a one-frame tail.
  send({ do: "flush" });
  card.process([], [[new Float32Array(128), new Float32Array(128)]]);
  send({ do: "resume" });
  send({ held: false });
  send({ pcm: new Float32Array(4097).fill(0.5).fill(0, 2400, 3600), channels: 1 });
  const blocks = [];
  for (let at = 0; at < 4097; at += 128) {
    scope.currentTime = 1 + at / rate;
    const out = [new Float32Array(128), new Float32Array(128)];
    card.process([], [out]);
    blocks.push(out);
  }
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
  let Out;
  const scope = { sampleRate: rate, currentTime: 0, currentFrame: 0, AudioWorkletProcessor: class { port = {}; }, registerProcessor: (_, processor) => { Out = processor; } };
  runInNewContext(worklet, scope);
  const card = new Out();
  const reports = [];
  const worker = { postMessage: (data) => reports.push(data.played) };
  card.port.onmessage({ data: worker });
  const play = (seconds) => {
    for (let at = 0; at < seconds * rate; at += 128) card.process([], [[new Float32Array(128), new Float32Array(128)]]);
  };
  worker.onmessage({ data: { do: "resume" } });
  worker.onmessage({ data: { pcm: new Float32Array(20 * rate).fill(0.5), channels: 2 } });
  play(4.1);
  assert.equal(reports.length, 9);
  assert.equal(reports[0], 128);
  worker.onmessage({ data: { do: "pause" } });
  play(1);
  const paused = reports.at(-1);
  assert.equal(reports.length, 10, "where it stopped, and then nothing");
  worker.onmessage({ data: { do: "resume" } });
  play(0.1);
  assert.deepEqual(reports.slice(10), [paused + 128]);
});

test("a seek fades in the new music without bringing the old music back", () => {
  let Out;
  const scope = { sampleRate: rate, currentTime: 0, currentFrame: 0, AudioWorkletProcessor: class { port = {}; }, registerProcessor: (_, processor) => { Out = processor; } };
  runInNewContext(worklet, scope);
  const card = new Out();
  const reports = [];
  const worker = { postMessage: (data) => reports.push(data) };
  card.port.onmessage({ data: worker });
  const send = (data) => worker.onmessage({ data });
  const render = (ms) => {
    const heard = [];
    for (let at = 0; at < ms * rate / 1000; at += 128) {
      const out = [new Float32Array(128), new Float32Array(128)];
      card.process([], [out]);
      heard.push(...out[0]);
      scope.currentFrame += 128;
    }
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
  let Out;
  runInNewContext(worklet, { sampleRate: rate, currentTime: 0, currentFrame: 0, AudioWorkletProcessor: class { port = {}; }, registerProcessor: (_, processor) => { Out = processor; } });
  const card = new Out();
  const worker = { postMessage: () => {} };
  card.port.onmessage({ data: worker });
  const pcm = Float32Array.from({ length: 2 * rate }, (_, i) => Math.sin(i / 7) * (i % 2 ? 0.3 : 0.9));
  worker.onmessage({ data: { do: "resume" } });
  worker.onmessage({ data: { do: "volume", level: 0.5 } });
  // Chunks that end inside a block.
  for (let at = 0; at < pcm.length; at += 6002) worker.onmessage({ data: { pcm: pcm.slice(at, at + 6002), channels: 2 } });
  const heard = [];
  for (let at = 0; at + 128 <= rate; at += 128) {
    const out = [new Float32Array(128), new Float32Array(128)];
    card.process([], [out]);
    for (let i = 0; i < 128; i++) heard.push(out[0][i], out[1][i]);
  }
  // Past the 30 ms the edge and the volume take to settle.
  for (let i = 2 * 0.04 * rate; i < heard.length; i++) assert.equal(heard[i], Math.fround(pcm[i] * 0.5));
});

test("told when to start, the music plays from that very frame, and what comes too late is passed over", () => {
  for (const late of [0, 300]) {
    let Out;
    const scope = { sampleRate: rate, currentTime: 0, currentFrame: 0, AudioWorkletProcessor: class { port = {}; }, registerProcessor: (_, processor) => { Out = processor; } };
    runInNewContext(worklet, scope);
    const card = new Out();
    const reports = [];
    const worker = { postMessage: (data) => reports.push(structuredClone(data)) };
    card.port.onmessage({ data: worker });
    const heard = [];
    const block = () => {
      const out = [new Float32Array(128), new Float32Array(128)];
      card.process([], [out]);
      heard.push(...out[0]);
      scope.currentFrame += 128;
    };
    const from = 1000 - late;
    // The block the order comes in is already past its frame when it is late.
    while (late > 0 && scope.currentFrame < 1000) block();
    const first = late > 0 ? scope.currentFrame : from;
    worker.onmessage({ data: { do: "resume", at: from } });
    // A ramp of values that tell their own place; the edge opens over the first of them.
    worker.onmessage({ data: { pcm: Float32Array.from({ length: rate }, (_, i) => 0.1 + i / rate / 2), channels: 1 } });
    while (scope.currentFrame < 12_000) block();
    assert.ok(heard.slice(0, first).every((v) => v === 0), "silent until then");
    const at = 10_000;
    assert.ok(Math.abs(heard[at] - (0.1 + (at - from) / rate / 2)) < 1e-6, "the frame due then");
    const { played, frame, runs } = reports.at(-1);
    assert.deepEqual([frame - played, runs], [from, true]);
  }
});
