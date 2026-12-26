// The WebAssembly engine against the native one: `node tests/wasm_parity.mjs DIR`, after
// `demo/build.py` and `tests/wasm_expected.py DIR`.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { engine } from "../demo/engine.js";

const dir = process.argv[2];
const read = (path) => readFileSync(new URL(path, import.meta.url));
const want = JSON.parse(readFileSync(`${dir}/expected.json`, "utf8"));
const tw = await engine(read("../demo/data/tickwork.wasm"));
tw.panel(read("../demo/data/panel.bin"));

// Formula values: the same to the bit, any missing value matching any other.
const bytes = readFileSync(`${dir}/signals.f64`);
const native = new Float64Array(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.length));
const here = tw.signals(want.checks);
assert.equal(here.length, native.length, "number of values");
let present = 0;
for (let i = 0; i < here.length; i++) {
  if (Number.isNaN(native[i]) && Number.isNaN(here[i])) continue;
  assert.ok(Object.is(here[i], native[i]), `value ${i}: ${here[i]} here, ${native[i]} native`);
  present += 1;
}
console.log(`${want.checks.length} formulas: ${here.length} values identical, ${present} of them present`);

// Scores: Rust here against NumPy and pandas there.
function close(a, b, what) {
  if (a === null || b === null) return assert.equal(a, b, what);
  assert.ok(Math.abs(a - b) <= 1e-9 * Math.max(1, Math.abs(b)), `${what}: ${a} here, ${b} native`);
}
const scored = tw.score(want.examples);
want.scores.forEach((expected, i) => {
  for (const [key, value] of Object.entries(expected)) {
    const got = scored.reports[i][key];
    if (!Array.isArray(value)) close(got, value, `${key} of formula ${i}`);
    else {
      assert.equal(got.length, value.length, `${key} of formula ${i}`);
      value.forEach((v, k) => close(got[k], v, `${key}[${k}] of formula ${i}`));
    }
  }
});
console.log(`${want.scores.length} score reports agree to 1e-9`);

// Costs: what each charge takes and what is left, day by day.
for (const { formula, params, yearly, curve, aware } of want.costs) {
  const got = tw.costs(formula, params);
  assert.equal(got.aware.stretches, aware.stretches, `stretches, ${formula}`);
  assert.equal(got.aware.out, aware.out, `stretches stayed out, ${formula}`);
  for (const name of ["every", "less"]) {
    const [mine, theirs] = [got.aware[name], aware[name]];
    close(mine.net, theirs.net, `${name}: net a year, ${formula}`);
    close(mine.traded, theirs.traded, `${name}: traded a day, ${formula}`);
    assert.equal(mine.curve.length, theirs.curve.length, `${name} curve of ${formula}`);
    theirs.curve.forEach((v, i) => close(mine.curve[i], v, `${name}[${i}] of ${formula}`));
  }
  for (const [key, value] of Object.entries(yearly)) close(got.yearly[key], value, `${key} a year, ${formula}`);
  for (const [key, values] of Object.entries(curve)) {
    assert.equal(got.curve[key].length, values.length, `${key} curve of ${formula}`);
    values.forEach((v, i) => close(got.curve[key][i], v, `${key}[${i}] of ${formula}`));
  }
}
console.log(`${want.costs.length} cost accounts agree to 1e-9`);

// Coming in late: with a picture the book is the one read from the start, without one it is not.
tw.day(want.day.seed, want.day.messages, want.day.gap_us);
for (const permille of [0, 1, 100, 500, 900, 999, 1000]) {
  for (const delayUs of [0, 2e6, 4e9]) {
    const late = tw.join({ permille, delayUs });
    assert.ok(late.equal, `book from the picture, joining at ${permille}/1000 after ${delayUs} µs`);
    assert.ok(late.pictured.every((wrong) => !wrong), `shares wrong, ${permille}/1000`);
    if (permille === 500) assert.ok(late.unknown > 0 && late.listening.at(-1) >= 0);
  }
}
console.log("late joiners with a picture hold the same book");

// Orders shown whole: where the real one is passed on and somebody waited, a copy that knows the
// line trades with it.
const graded = tw.fills(want.day.seed);
assert.ok(graded.examples.length >= 4 && graded.tally.filled > 100, JSON.stringify(graded.tally));
assert.ok(graded.tally.known >= 0.9 * graded.tally.filled, JSON.stringify(graded.tally));
for (const one of graded.examples) {
  assert.equal(one.grid.length, one.at.length * one.rows);
  assert.equal(one.fills.real.at(-1)[1], one.shares);
}
console.log(`orders beside their copies: ${JSON.stringify(graded.tally)}`);

// Backtests: the same orders and fills.
for (const { params, digest, orders, fills, value, fees } of want.replays) {
  const run = tw.replay(params);
  assert.deepEqual(
    { digest: run.digest, orders: run.orders, fills: run.fills.length, value: run.value, fees: run.fees },
    { digest, orders, fills, value, fees },
  );
  console.log(`replay ${JSON.stringify(params)}: ${orders} orders, ${fills} fills, digest ${digest}`);
}
