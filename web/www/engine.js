// The engine, running in a Web Worker (engine-worker.js).
//
// A search cannot be interrupted, so stopping one means replacing the worker
// with a fresh one, which takes a few milliseconds.

// What a request ends with when the worker is replaced before it answers.
export class Cancelled extends Error {}

// The engine could not be started or broke down. `reason` is "load" (its file
// did not arrive), "unsupported" (the browser is too old for it) or "crash".
export class EngineFailure extends Error {
  constructor(reason, details) {
    super(`${reason}: ${details}`);
    this.reason = reason;
  }
}

export class Engine {
  #createWorker;
  #worker = null;
  #nextId = 0;
  #pending = new Map();

  constructor(createWorker = () => new Worker("engine-worker.js", { type: "module" })) {
    this.#createWorker = createWorker;
  }

  // Sends one command of web/src/lib.rs and returns the answer. `onLine` gets
  // the lines that the engine writes on the way there.
  ask(command, onLine = null) {
    this.#worker ??= this.#start();
    return new Promise((resolve, reject) => {
      const id = this.#nextId++;
      this.#pending.set(id, { resolve, reject, onLine });
      this.#worker.postMessage({ id, command });
    });
  }

  // Ends whatever the engine is doing. The next request finds it as if just
  // started.
  restart() {
    this.#end(new Cancelled("the engine was restarted"));
  }

  #start() {
    const worker = this.#createWorker();
    worker.onmessage = ({ data }) => {
      if (worker !== this.#worker) return;
      const request = this.#pending.get(data.id);
      if (!request) return;
      if (data.line !== undefined) {
        request.onLine?.(data.line);
        return;
      }
      this.#pending.delete(data.id);
      if (data.error === undefined) {
        request.resolve(data.answer);
      } else {
        // Nothing more can be expected of this one.
        const failure = new EngineFailure(data.reason ?? "crash", data.error);
        request.reject(failure);
        this.#end(failure);
      }
    };
    worker.onerror = (event) => {
      event.preventDefault?.();
      if (worker === this.#worker) this.#end(new EngineFailure("load", event.message ?? "no worker"));
    };
    return worker;
  }

  #end(error) {
    this.#worker?.terminate();
    this.#worker = null;
    const requests = [...this.#pending.values()];
    this.#pending.clear();
    for (const request of requests) request.reject(error);
  }
}
