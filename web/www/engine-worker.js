// Runs the engine in a Web Worker, so that the page stays responsive while it
// thinks. Each message { id, command } is answered with { id, answer } or, if
// the engine fails, with { id, error, reason }; see EngineFailure in engine.js
// for the reasons. Before that, { id, line } passes on every line that the
// engine writes, at once, even while it goes on searching.

import { loadEngine } from "./fishrod.js";

// The smallest module with a vector instruction. The engine is built with
// them; browsers from before 2021 (Safari: 2023) do not know them.
const VECTORS = new Uint8Array([
  0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0, 10, 10, 1, 8, 0, 65, 0, 253, 15, 253, 98, 11,
]);

class Failure extends Error {
  constructor(reason, details) {
    super(details);
    this.reason = reason;
  }
}

async function load() {
  if (!WebAssembly.validate(VECTORS)) throw new Failure("unsupported", "no WebAssembly SIMD");
  let bytes;
  try {
    let response = await fetch("fishrod.wasm");
    // The browser may have kept this answer from an earlier failure.
    if (!response.ok) response = await fetch("fishrod.wasm", { cache: "reload" });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    bytes = await response.arrayBuffer();
  } catch (error) {
    throw new Failure("load", String(error));
  }
  return loadEngine(bytes);
}

const engine = load();
// Reported in answer to the first command.
engine.catch(() => {});

onmessage = async (event) => {
  const { id, command } = event.data;
  try {
    const answer = (await engine).command(command, (line) => postMessage({ id, line }));
    postMessage({ id, answer });
  } catch (error) {
    postMessage({ id, error: String(error), reason: error.reason ?? "crash" });
  }
};
