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
  assert.deepEqual(normal.reports.map((r) => r.played), [0, 2048, 4096, 4097]);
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
