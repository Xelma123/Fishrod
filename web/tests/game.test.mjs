// The game without a page and without an engine: a stand-in for the engine
// answers when the test tells it to, so that every order of events can be
// tried.
//
// Run all tests of the page with: node --test web/tests/*.test.mjs

import assert from "node:assert/strict";
import { test } from "node:test";

import { START_FEN } from "../www/chess.js";
import { Cancelled, EngineFailure } from "../www/engine.js";
import { Game, today } from "../www/game.js";

// Lets everything run that is ready to.
const settle = () => new Promise((resolve) => setImmediate(resolve));

// An engine whose answers wait for `answer`. It takes every move for legal
// that `legal` names, and gives games the status that `status` says.
class StandIn {
  waiting = [];
  asked = [];
  restarts = 0;
  legal = ["e2e4", "d2d4", "e7e5", "d7d5", "g1f3", "a7a8q", "a7a8n"];
  status = {};
  reply = "e7e5";

  ask(command) {
    this.asked.push(command);
    return new Promise((resolve, reject) => this.waiting.push({ command, resolve, reject }));
  }

  restart() {
    this.restarts++;
    const requests = this.waiting;
    this.waiting = [];
    for (const { reject } of requests) reject(new Cancelled("restarted"));
  }

  describe(moves) {
    if (moves.includes("e2e5")) return "error illegal or unknown move 'e2e5'";
    const turn = moves.length % 2 === 0 ? "w" : "b";
    const status = this.status[moves.join(" ")] ?? "ongoing";
    const board = START_FEN.split(" ")[0];
    return [`fen ${board} ${turn} KQkq - 0 ${moves.length}`, `turn ${turn}`, "check 0", `legal ${this.legal.join(" ")}`, `status ${status}`, `san ${moves.join(" ")}`].join("\n");
  }

  // Answers the oldest request, and what follows from it.
  async answer() {
    const { command, resolve } = this.waiting.shift();
    const [name, ...rest] = command.split(" ").filter(Boolean);
    if (name === "state") resolve(this.describe(rest));
    else if (name === "play") resolve(`bestmove ${this.reply} score cp 10 depth 9 nodes 1 time 1`);
    else resolve("ok");
    await settle();
  }

  async answerAll() {
    while (this.waiting.length > 0) await this.answer();
  }

  count(name) {
    return this.asked.filter((command) => command.startsWith(name)).length;
  }
}

function start(saved = null) {
  const engine = new StandIn();
  const events = [];
  const game = new Game(engine, (event) => events.push(event), { pause: async () => {}, random: () => 0.5 });
  game.resume(saved);
  return { engine, game, events };
}

test("a move is answered by the engine", async () => {
  const { engine, game, events } = start();
  assert.equal(game.canMove, false, "not before the engine has answered");
  await engine.answerAll();
  assert.equal(game.canMove, true);
  assert.equal(game.play("e2e4"), true);
  await engine.answerAll();
  assert.deepEqual(game.moves, ["e2e4", "e7e5"]);
  assert.equal(game.canMove, true);
  assert.deepEqual(events.filter(({ moved }) => moved).map(({ moved }) => moved), ["e2e4", "e7e5"]);
});

test("only the player's legal moves are played, and only on their turn", async () => {
  const { engine, game } = start();
  await engine.answerAll();
  assert.equal(game.play("h2h4"), false);
  assert.equal(game.play("e2e4"), true);
  assert.equal(game.play("d2d4"), false, "while the position is unknown");
  await engine.answer();
  assert.equal(game.thinking, true);
  assert.equal(game.play("d2d4"), false, "while the engine thinks");
  await engine.answerAll();
  assert.deepEqual(game.moves, ["e2e4", "e7e5"]);
});

test("a new game as black while the engine is still loading has one first move", async () => {
  const { engine, game } = start();
  game.begin({ player: "b", level: "easy" });
  engine.reply = "e2e4";
  await engine.answerAll();
  assert.equal(engine.count("play"), 1);
  assert.deepEqual(game.moves, ["e2e4"]);
  assert.equal(game.failure, null);
  assert.equal(game.canMove, true);
});

test("no move of the old game gets into a new one", async () => {
  const { engine, game } = start({ moves: ["d2d4"], player: "b", level: "medium" });
  await engine.answerAll();
  assert.equal(game.play("d7d5"), true);
  await engine.answer();
  assert.equal(game.thinking, true);
  // The player gives up on this game while the engine thinks, and is quick
  // to touch the board.
  game.begin({ player: "w", level: "medium" });
  assert.equal(engine.restarts, 1);
  assert.equal(game.play("e7e5"), false);
  assert.equal(game.position.fen, START_FEN);
  await engine.answerAll();
  assert.deepEqual(game.moves, []);
  assert.equal(game.canMove, true);
});

test("taking back ends the engine's thinking and its move never arrives", async () => {
  const { engine, game } = start();
  await engine.answerAll();
  game.play("e2e4");
  await engine.answer();
  assert.equal(game.thinking, true);
  game.takeBack();
  assert.equal(game.thinking, false);
  await engine.answerAll();
  assert.deepEqual(game.moves, []);
  assert.equal(game.canMove, true);
  assert.equal(game.canTakeBack, false);
});

test("taking back goes to before the player's own last move", async () => {
  const { engine, game } = start({ moves: ["d2d4", "d7d5", "g1f3"], player: "b", level: "medium" });
  await engine.answerAll();
  assert.equal(game.canTakeBack, true);
  game.takeBack();
  await engine.answerAll();
  assert.deepEqual(game.moves, ["d2d4"]);
  // The engine's first move is not the player's to take back.
  assert.equal(game.canTakeBack, false);
  game.takeBack();
  assert.deepEqual(game.moves, ["d2d4"]);
});

test("resigning ends the game for good, until a move is taken back", async () => {
  const { engine, game, events } = start({ moves: ["e2e4", "e7e5"], player: "w", level: "hard" });
  await engine.answerAll();
  events.length = 0;
  game.resign();
  assert.equal(game.play("a7a8q"), false, "not even a promotion chosen before");
  await engine.answerAll();
  assert.deepEqual(game.result, { reason: "resigned", winner: "b", code: "0-1" });
  assert.equal(events.filter(({ ended }) => ended).length, 1);
  assert.equal(engine.count("play"), 0);
  game.takeBack();
  await engine.answerAll();
  assert.equal(game.result, null);
  assert.deepEqual(game.moves, []);
});

test("the end of a game is announced once, but not when a finished game is opened", async () => {
  const moves = ["e2e4", "e7e5", "d2d4"];
  const { engine, game, events } = start({ moves: moves.slice(0, 2), player: "w", level: "easy" });
  engine.status[moves.join(" ")] = "checkmate";
  await engine.answerAll();
  game.play("d2d4");
  await engine.answerAll();
  assert.deepEqual(game.result, { reason: "checkmate", winner: "w", code: "1-0" });
  assert.equal(events.filter(({ ended }) => ended).length, 1);
  assert.equal(engine.count("play"), 0);

  for (const saved of [game.save(), { ...game.save(), moves: ["e2e4"], resigned: true }]) {
    const again = start(saved);
    again.engine.status = engine.status;
    await again.engine.answerAll();
    assert.notEqual(again.game.result, null);
    assert.equal(again.events.filter(({ ended }) => ended).length, 0);
  }
});

test("a draw has no winner", async () => {
  const { engine, game } = start({ moves: ["e2e4"], player: "b", level: "easy" });
  engine.status["e2e4"] = "stalemate";
  await engine.answerAll();
  assert.deepEqual(game.result, { reason: "stalemate", winner: null, code: "1/2-1/2" });
});

test("an engine that does not load leaves the saved game alone", async () => {
  const saved = { id: "one", moves: ["e2e4", "e7e5"], player: "w", level: "hard", resigned: false, date: "2026-12-01", fen: "8/8/8/8/8/8/8/K1k5 w - - 0 3" };
  const { engine, game } = start(saved);
  engine.waiting.shift().reject(new EngineFailure("load", "HTTP 503"));
  await settle();
  assert.equal(game.failure.reason, "load");
  assert.equal(game.canMove, false);
  assert.deepEqual(game.save(), saved);
  assert.equal(game.position.board[0], "wK", "the last position is shown meanwhile");
  // The connection is back.
  game.retry();
  await engine.answerAll();
  assert.equal(game.failure, null);
  assert.equal(game.canMove, true);
  assert.deepEqual(game.moves, saved.moves);
});

test("after a breakdown the engine is asked for its move again", async () => {
  const { engine, game } = start();
  await engine.answerAll();
  game.play("e2e4");
  await engine.answer();
  engine.waiting.shift().reject(new EngineFailure("crash", "unreachable"));
  await settle();
  assert.equal(game.failure.reason, "crash");
  assert.equal(game.thinking, false);
  game.retry();
  await engine.answerAll();
  assert.deepEqual(game.moves, ["e2e4", "e7e5"]);
  assert.equal(game.failure, null);
  // Any other change clears the failure, too.
  game.play("g1f3");
  await engine.answer();
  engine.waiting.shift().reject(new EngineFailure("crash", "unreachable"));
  await settle();
  game.takeBack();
  assert.equal(game.failure, null);
});

test("nonsense in the store does no harm", async () => {
  for (const saved of [null, 7, {}, { moves: "e2e4" }, { moves: ["e2e4", "x"], player: "?", level: "?", date: 5, fen: "8/8" }]) {
    const { engine, game } = start(saved);
    await engine.answerAll();
    assert.equal(game.failure, null);
    assert.ok(["w", "b"].includes(game.player));
  }
  // Moves that are not legal: a new game.
  const { engine, game } = start({ moves: ["e2e5", "e7e5"], player: "w", level: "easy", resigned: true });
  await engine.answerAll();
  assert.deepEqual([game.moves, game.result, game.canMove], [[], null, true]);
});

test("a game keeps the day it began", async () => {
  assert.equal(today(new Date(2026, 0, 5, 23, 59)), "2026-01-05");
  const { engine, game } = start({ moves: [], player: "w", level: "easy", date: "2026-11-30" });
  await engine.answerAll();
  assert.equal(game.save().date, "2026-11-30");
  // Games saved by earlier versions do not say.
  assert.equal(start({ moves: [], player: "w", level: "easy" }).game.date, null);
  const { id } = game;
  game.begin({ player: "w", level: "easy" });
  assert.equal(game.date, today());
  assert.notEqual(game.id, id);
});
