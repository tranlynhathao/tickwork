// The Rust engine, compiled to WebAssembly, behind a few calls. Used by the page and by the test
// that compares it with the native engine (tests/wasm_parity.mjs).

export async function engine(wasm) {
  const { instance } = await WebAssembly.instantiate(wasm, {});
  const x = instance.exports;

  // An answer is its length in four bytes followed by that many bytes.
  const take = (ptr) => {
    const length = new DataView(x.memory.buffer).getUint32(ptr, true);
    const out = new Uint8Array(x.memory.buffer, ptr + 4, length).slice();
    x.tw_release(ptr, length + 4);
    return out;
  };
  const send = (call, bytes) => {
    const ptr = x.tw_alloc(bytes.length);
    new Uint8Array(x.memory.buffer, ptr, bytes.length).set(bytes);
    const out = take(x[call](ptr, bytes.length));
    x.tw_release(ptr, bytes.length);
    return out;
  };
  const text = (s) => new TextEncoder().encode(s);
  const json = (bytes) => {
    const value = JSON.parse(new TextDecoder().decode(bytes));
    if (value.error) throw new Error(value.error);
    return value;
  };

  return {
    panel: (bytes) => json(send("tw_panel", bytes)),
    score: (formulas) => json(send("tw_score", text(formulas.join("\n")))),
    signals: (formulas) => new Float64Array(send("tw_signals", text(formulas.join("\n"))).buffer),
    day: (seed, messages, gapUs) => x.tw_day(seed, messages, gapUs),
    replay: ({ strategy = 0, size = 200, limit = 600, back = 0, feedUs = 20, orderUs = 30, columns = 600 }) =>
      json(take(x.tw_replay(strategy, size, limit, back, feedUs, orderUs, columns))),
  };
}
