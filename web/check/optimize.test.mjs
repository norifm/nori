import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

test("the web build reuses only an intact optimization of the same module", (t) => {
  const root = mkdtempSync(join(tmpdir(), "nori web "));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const pkg = join(root, "web/dist/pkg");
  const previous = join(root, "previous");
  const old = join(previous, "pkg/core.wasm");
  const output = join(pkg, "core.wasm");
  const script = join(root, "web/optimize.py");
  for (const dir of [pkg, join(previous, "pkg"), join(root, "target")]) mkdirSync(dir, { recursive: true });
  copyFileSync(new URL("../optimize.py", import.meta.url), script);

  function build(value, ci = "", level = "-Oz") {
    const hadOutput = existsSync(old);
    const wat = `(module (func (export "value") (result i32) (i32.const ${value})))`;
    writeFileSync(join(pkg, "core_bg.wasm"), wat);
    execFileSync("python3", [script, "core", level, previous], { env: { ...process.env, CI: ci } });
    const module = new WebAssembly.Module(readFileSync(output));
    assert.equal(new WebAssembly.Instance(module).exports.value(), value);
    const reused = hadOutput && !existsSync(old);
    renameSync(output, old);
    return reused;
  }

  assert.equal(build(1), false);
  assert.equal(build(1), true);
  assert.equal(build(2), false);
  writeFileSync(old, "damaged");
  assert.equal(build(2), false);
  assert.equal(build(2, "true"), false);
  assert.equal(build(2, "", "-O0"), false, "a check build runs Binaryen even with a matching release in the cache");
  assert.equal(build(2, "", "-O0"), false, "a repeated check build still runs Binaryen");
});
