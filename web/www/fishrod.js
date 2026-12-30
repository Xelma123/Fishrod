// Loads the Fishrod engine, compiled to WebAssembly, and talks to it through
// its text command interface (see web/src/lib.rs for the commands). Works in
// browsers, in a Web Worker too, and in Node.
//
// The engine is built for WASI, the WebAssembly system interface, but only
// uses five of its functions; they are provided here.

export async function loadEngine(bytes) {
  let memory;
  const view = () => new DataView(memory.buffer);
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  // What the engine writes comes in pieces; a line is passed on once it is
  // complete. Standard output (1) is for whoever gave the command, errors (2)
  // go to the console.
  let onLine = null;
  const streams = new Map([
    [1, { rest: "", pass: (line) => onLine?.(line) }],
    [2, { rest: "", pass: (line) => console.error(`Fishrod: ${line}`) }],
  ]);

  const wasi = {
    // No environment variables.
    environ_sizes_get(countAddress, sizeAddress) {
      view().setUint32(countAddress, 0, true);
      view().setUint32(sizeAddress, 0, true);
      return 0;
    },
    environ_get() {
      return 0;
    },
    // The time in nanoseconds: the monotonic clock (id 1) for measuring how
    // long the engine thinks, the realtime clock (id 0) otherwise.
    clock_time_get(id, precision, timeAddress) {
      const millis = id === 0 ? Date.now() : performance.now();
      view().setBigUint64(timeAddress, BigInt(Math.round(millis * 1e6)), true);
      return 0;
    },
    fd_write(fd, vectors, count, writtenAddress) {
      const stream = streams.get(fd);
      let written = 0;
      for (let i = 0; i < count; i++) {
        const address = view().getUint32(vectors + 8 * i, true);
        const length = view().getUint32(vectors + 8 * i + 4, true);
        stream.rest += decoder.decode(new Uint8Array(memory.buffer, address, length));
        written += length;
      }
      const lines = stream.rest.split("\n");
      stream.rest = lines.pop();
      lines.forEach(stream.pass);
      view().setUint32(writtenAddress, written, true);
      return 0;
    },
    proc_exit(code) {
      throw new Error(`Fishrod stopped with exit code ${code}`);
    },
  };

  const { instance } = await WebAssembly.instantiate(bytes, {
    wasi_snapshot_preview1: wasi,
  });
  memory = instance.exports.memory;
  const { fishrod_command_buffer, fishrod_run, fishrod_answer } = instance.exports;

  return {
    // Sends one command and returns the engine's answer. `listener` gets the
    // lines that the engine writes on the way there.
    command(text, listener = null) {
      const bytes = encoder.encode(text);
      const room = fishrod_command_buffer(bytes.length) >>> 0;
      new Uint8Array(memory.buffer, room, bytes.length).set(bytes);
      onLine = listener;
      const length = fishrod_run() >>> 0;
      return decoder.decode(new Uint8Array(memory.buffer, fishrod_answer() >>> 0, length));
    },
  };
}
