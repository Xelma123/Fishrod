// The engine's client, with a stand-in for the worker.

import assert from "node:assert/strict";
import { test } from "node:test";

import { Cancelled, Engine, EngineFailure } from "../www/engine.js";

function setUp() {
  const workers = [];
  const engine = new Engine(() => {
    const worker = { sent: [], ended: false, postMessage: (data) => worker.sent.push(data), terminate: () => (worker.ended = true) };
    workers.push(worker);
    return worker;
  });
  return { engine, workers };
}

test("answers find their requests in any order", async () => {
  const { engine, workers } = setUp();
  assert.equal(workers.length, 0, "the worker starts with the first request");
  const [first, second] = [engine.ask("state"), engine.ask("bench")];
  const [worker] = workers;
  assert.deepEqual(worker.sent.map(({ command }) => command), ["state", "bench"]);
  worker.onmessage({ data: { id: worker.sent[1].id, answer: "b" } });
  worker.onmessage({ data: { id: worker.sent[0].id, answer: "a" } });
  assert.deepEqual(await Promise.all([first, second]), ["a", "b"]);
});

test("a restart cancels what is pending and ignores late answers", async () => {
  const { engine, workers } = setUp();
  const old = engine.ask("play");
  engine.restart();
  await assert.rejects(old, Cancelled);
  assert.equal(workers[0].ended, true);
  const next = engine.ask("state");
  assert.equal(workers.length, 2);
  workers[0].onmessage({ data: { id: workers[1].sent[0].id, answer: "late" } });
  workers[1].onmessage({ data: { id: workers[1].sent[0].id, answer: "new" } });
  assert.equal(await next, "new");
  // Nothing to restart: nothing happens.
  engine.restart();
  engine.restart();
});

test("after a breakdown the next request gets a new worker", async () => {
  const { engine, workers } = setUp();
  const [failing, waiting] = [engine.ask("play"), engine.ask("state")];
  workers[0].onmessage({ data: { id: workers[0].sent[0].id, error: "unreachable", reason: "crash" } });
  await assert.rejects(failing, (error) => error instanceof EngineFailure && error.reason === "crash");
  await assert.rejects(waiting, EngineFailure);
  assert.equal(workers[0].ended, true);
  engine.ask("state");
  assert.equal(workers.length, 2);
});

test("a worker that cannot start is reported", async () => {
  const { engine, workers } = setUp();
  const request = engine.ask("state");
  workers[0].onerror({ message: "404" });
  await assert.rejects(request, (error) => error.reason === "load");
});

test("lines arrive before the answer", async () => {
  const { engine, workers } = setUp();
  const lines = [];
  const request = engine.ask("analyse 1 0 0", (line) => lines.push(line));
  const { id } = workers[0].sent[0];
  workers[0].onmessage({ data: { id, line: "one" } });
  workers[0].onmessage({ data: { id, line: "two" } });
  workers[0].onmessage({ data: { id, answer: "" } });
  assert.equal(await request, "");
  assert.deepEqual(lines, ["one", "two"]);
  // Nobody listens: nothing happens.
  engine.ask("analyse 1 0 0").catch(() => {});
  workers[0].onmessage({ data: { id: workers[0].sent[1].id, line: "three" } });
});
