import assert from "node:assert/strict";
import { test } from "node:test";

import { Analyst, gameWords, parseLine } from "../www/analysis.js";
import { Cancelled, EngineFailure } from "../www/engine.js";

const settle = () => new Promise((resolve) => setImmediate(resolve));

// An engine that says what the test tells it to say.
class StandIn {
  requests = [];
  restarts = 0;
  ask(command, onLine) {
    return new Promise((resolve, reject) => this.requests.push({ command, onLine, resolve, reject }));
  }
  restart() {
    this.restarts++;
    this.requests.at(-1).reject(new Cancelled("restarted"));
  }
}

const line = (number, depth, score, move) =>
  `line ${number} depth ${depth} score ${score} nodes 100 time 5 pv ${move} e7e5 san ${move.slice(2)} e5`;

test("lines of the engine are read", () => {
  assert.deepEqual(parseLine("line 2 depth 14 score cp -35 nodes 120000 time 90 pv g1f3 b8c6 san Nf3 Nc6"), {
    number: 2,
    depth: 14,
    nodes: 120000,
    time: 90,
    score: { cp: -35 },
    uci: ["g1f3", "b8c6"],
    san: ["Nf3", "Nc6"],
  });
  assert.deepEqual(parseLine("line 1 depth 3 score mate -1 nodes 9 time 0 pv d8h4 san Qh4#").score, { mate: -1 });
});

test("games are named by their moves and their start", () => {
  assert.equal(gameWords({ moves: ["e2e4", "e7e5"] }), "e2e4 e7e5");
  assert.equal(gameWords({}), "");
  const fen = "8/8/8/8/8/8/8/K1k5 w - - 0 1";
  assert.equal(gameWords({ fen, moves: ["a1a2"] }), `fen ${fen} moves a1a2`);
});

test("an analysis is told as it grows", async () => {
  const engine = new StandIn();
  const analyst = new Analyst(engine);
  const updates = [];
  analyst.start({ moves: ["e2e4"] }, { lines: 2, nodes: 5000 }, (update) => updates.push(update));
  const [request] = engine.requests;
  assert.equal(request.command, "analyse 2 5000 0 e2e4");
  request.onLine(line(1, 1, "cp 10", "a2a3"));
  request.onLine(line(2, 1, "cp 5", "b2b3"));
  request.onLine(line(1, 2, "cp 20", "c2c3"));
  assert.deepEqual(updates.map(({ lines }) => lines.map(({ depth, uci }) => depth + uci[0])), [["1a2a3"], ["1a2a3", "1b2b3"], ["2c2c3", "1b2b3"]]);
  assert.equal(analyst.isRunning, true);
  request.resolve("");
  await settle();
  assert.equal(updates.at(-1).done, true);
  assert.equal(updates.at(-1).lines.length, 2);
  assert.equal(analyst.isRunning, false);
  analyst.stop();
  assert.equal(engine.restarts, 0, "nothing to stop");
});

test("the next analysis ends the last one", async () => {
  const engine = new StandIn();
  const analyst = new Analyst(engine);
  const [first, second] = [[], []];
  analyst.start({}, {}, (update) => first.push(update));
  analyst.start({ moves: ["d2d4"] }, {}, (update) => second.push(update));
  assert.equal(engine.restarts, 1);
  // Whatever the first one still says goes nowhere.
  engine.requests[0].onLine(line(1, 1, "cp 10", "a2a3"));
  engine.requests[1].onLine(line(1, 1, "cp 7", "d7d5"));
  await settle();
  assert.deepEqual([first.length, second.length], [0, 1]);
  analyst.stop();
  await settle();
  assert.equal(engine.restarts, 2);
  assert.deepEqual([first.length, second.length], [0, 1]);
});

test("failures are told", async () => {
  const engine = new StandIn();
  const analyst = new Analyst(engine);
  const updates = [];
  analyst.start({}, {}, (update) => updates.push(update));
  engine.requests[0].reject(new EngineFailure("crash", "unreachable"));
  await settle();
  assert.equal(updates[0].failure.reason, "crash");
  assert.equal(analyst.isRunning, false);
  analyst.start({ moves: ["e2e5"] }, {}, (update) => updates.push(update));
  engine.requests[1].resolve("error illegal or unknown move 'e2e5'");
  await settle();
  assert.match(updates[1].failure.message, /e2e5/);
});
