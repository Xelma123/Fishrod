// Looking at a game, without a page and without an engine: stand-ins answer
// when the test tells them to.

import assert from "node:assert/strict";
import { test } from "node:test";

import { Analyst } from "../www/analysis.js";
import { START_FEN } from "../www/chess.js";
import { Cancelled, EngineFailure } from "../www/engine.js";
import { Study } from "../www/study.js";
import { MoveTree } from "../www/tree.js";

const settle = () => new Promise((resolve) => setImmediate(resolve));

const LEGAL = ["e2e4", "d2d4", "e7e5", "d7d5", "c7c5", "g1f3", "b8c6"];

// The position after `moves`, as the engine describes it.
function describe(moves, status = "ongoing") {
  const turn = moves.length % 2 === 0 ? "w" : "b";
  const fen = `${START_FEN.split(" ")[0]} ${turn} KQkq - 0 ${moves.length}`;
  const san = moves.map((move) => move.toUpperCase());
  return [`fen ${fen}`, `turn ${turn}`, "check 0", `legal ${LEGAL.join(" ")}`, `status ${status}`, `san ${san.join(" ")}`].join("\n");
}

const position = (moves) => ({ fen: `after ${moves}`, legal: LEGAL, status: "ongoing", turn: "w", check: false, san: moves.map((move) => move.toUpperCase()) });

// Knows the rules: answers when told to.
class Rules {
  waiting = [];
  status = {};
  ask(command) {
    return new Promise((resolve, reject) => this.waiting.push({ moves: command.split(" ").slice(1).filter(Boolean), resolve, reject }));
  }
  async answer(count = this.waiting.length) {
    for (const { moves, resolve } of this.waiting.splice(0, count)) resolve(describe(moves, this.status[moves.join(" ")]));
    await settle();
  }
}

// Looks for the best moves: says what the test wants it to.
class Searcher {
  requests = [];
  restarts = 0;
  ask(command, onLine) {
    return new Promise((resolve, reject) => this.requests.push({ command, onLine, resolve, reject }));
  }
  restart() {
    this.restarts++;
    this.requests.at(-1).reject(new Cancelled("restarted"));
  }
  say(depth, score, move, number = 1) {
    this.requests.at(-1).onLine(`line ${number} depth ${depth} score cp ${score} nodes 1 time 1 pv ${move} b8c6 san X Nc6`);
  }
  get commands() {
    return this.requests.map(({ command }) => command);
  }
}

function start({ moves = [], lines = 0 } = {}) {
  const rules = new Rules();
  const searcher = new Searcher();
  const events = [];
  const study = new Study({ rules, analyst: new Analyst(searcher) }, (event) => events.push(event), { pause: async () => {} });
  study.look(lines);
  study.follow(moves, position(moves));
  return { study, rules, searcher, events };
}

test("while the game is played the study stays at its end", async () => {
  const { study, rules, searcher } = start({ moves: ["e2e4"], lines: 1 });
  await settle();
  assert.deepEqual(searcher.commands, ["analyse 1 0 20000 e2e4"]);
  // It cannot be led away.
  study.first();
  assert.equal(study.play("c7c5"), false);
  assert.equal(study.at.move, "e2e4");
  // A move is played: the engine stops at once and begins again when the
  // position is known.
  study.follow(["e2e4", "e7e5"]);
  assert.equal(searcher.restarts, 1);
  assert.deepEqual([study.at.move, study.shown.move], ["e7e5", "e2e4"]);
  await settle();
  assert.equal(searcher.requests.length, 1);
  study.follow(["e2e4", "e7e5"], position(["e2e4", "e7e5"]));
  await settle();
  assert.equal(searcher.commands.at(-1), "analyse 1 0 20000 e2e4 e7e5");
  assert.equal(study.shown, study.at);
  // Being told the same again changes nothing.
  study.follow(["e2e4", "e7e5"], position(["e2e4", "e7e5"]));
  await settle();
  assert.deepEqual([searcher.requests.length, searcher.restarts], [2, 1]);
  assert.equal(rules.waiting.length, 0, "the game knows the positions");
});

test("an open study goes through the game", async () => {
  const { study, rules, events } = start({ moves: ["e2e4", "e7e5", "g1f3"] });
  study.open();
  assert.equal(study.at.move, "g1f3");
  // The other positions are asked for right away.
  assert.deepEqual(rules.waiting.map(({ moves }) => moves.length), [0, 1, 2]);
  await rules.answer();
  events.length = 0;
  study.previous();
  study.previous();
  study.next();
  study.first();
  study.previous();
  study.last();
  study.next();
  assert.equal(study.at.move, "g1f3");
  // Single steps can be animated, there and back.
  assert.deepEqual(events.map(({ moved }) => moved), ["f3g1", "e5e7", "e7e5", null, null]);
  assert.equal(rules.waiting.length, 0);
});

test("moves are tried, and named when the engine has answered", async () => {
  const { study, rules, events } = start({ moves: ["e2e4", "e7e5"] });
  study.open();
  await rules.answer();
  study.go(study.tree.game[0]);
  events.length = 0;
  assert.equal(study.play("a2a3"), false, "not legal");
  assert.equal(study.play("c7c5"), true);
  assert.equal(study.play("g1f3"), false, "the position is not known yet");
  assert.deepEqual([study.at.san, study.shown.move], [null, "e2e4"]);
  await rules.answer();
  assert.deepEqual([study.at.san, study.shown.move], ["C7C5", "c7c5"]);
  assert.deepEqual(events.map(({ moved }) => moved), [null, "c7c5"]);
  // The move of the game is no alternative.
  study.previous();
  study.play("e7e5");
  assert.equal(study.at.played, true);
  assert.equal(study.at.parent.children.length, 2);
});

test("an answer for a position that has been left is kept, not shown", async () => {
  const { study, rules, events } = start({ moves: ["e2e4"] });
  study.open();
  await rules.answer();
  study.play("e7e5");
  study.previous();
  events.length = 0;
  await rules.answer();
  assert.equal(events.length, 0);
  assert.equal(study.shown.move, "e2e4");
  study.next();
  assert.equal(study.shown.move, "e7e5");
  assert.equal(rules.waiting.length, 0);
});

test("lines of the engine can be walked along, and removed again", async () => {
  const { study, rules } = start({ moves: ["e2e4"] });
  study.open();
  await rules.answer();
  const line = { uci: ["c7c5", "g1f3", "b8c6"], san: ["c5", "Nf3", "Nc6"] };
  study.walk(study.at, line, 2);
  assert.deepEqual(study.tree.path(study.at), ["e2e4", "c7c5", "g1f3"]);
  assert.deepEqual([study.at.san, study.at.parent.san], ["Nf3", "c5"]);
  await rules.answer();
  const gone = study.at;
  study.remove();
  assert.equal(study.at.move, "e2e4");
  assert.deepEqual(study.at.children, []);
  study.walk(gone, line, 1);
  assert.equal(study.at.move, "e2e4", "not from a position that is no longer there");
  // The game itself cannot be removed.
  study.remove();
  assert.equal(study.tree.game.length, 1);
});

test("the engine looks at whatever position comes up", async () => {
  const { study, rules, searcher, events } = start({ moves: ["e2e4", "e7e5"], lines: 3 });
  study.open();
  await rules.answer();
  events.length = 0;
  searcher.say(3, 10, "g1f3");
  assert.equal(study.at.found, null, "too early to tell");
  searcher.say(8, 30, "g1f3");
  searcher.say(8, 20, "d2d4", 2);
  assert.deepEqual(study.at.found.lines.map(({ uci }) => uci[0]), ["g1f3", "d2d4"]);
  assert.equal(study.isLooking, true);
  assert.ok(events.every(({ found }) => found));
  study.previous();
  await settle();
  assert.equal(searcher.restarts, 1);
  assert.equal(searcher.commands.at(-1), "analyse 3 0 20000 e2e4");
  // Back again: what was found is still there, until there is better.
  study.next();
  await settle();
  assert.equal(study.at.found.lines.length, 2);
  searcher.say(7, -50, "d2d4");
  assert.equal(study.at.found.lines[0].score.cp, 30);
  searcher.say(9, 35, "g1f3");
  assert.equal(study.at.found.lines[0].score.cp, 35);
  searcher.requests.at(-1).resolve("");
  await settle();
  assert.deepEqual([study.at.found.done, study.isLooking], [true, false]);
  // Nothing more to do here, not even if fewer lines are wanted.
  const { length } = searcher.requests;
  study.previous();
  study.next();
  study.look(1);
  await settle();
  assert.equal(study.isLooking, false);
  // The one before was not finished, but only leafed past.
  assert.equal(searcher.requests.length, length);
});

test("the engine rests when it is told to, and when a game is over", async () => {
  const { study, rules, searcher } = start({ moves: ["e2e4"], lines: 1 });
  await settle();
  study.rest(true);
  assert.deepEqual([study.isLooking, searcher.restarts], [false, 1]);
  study.rest(false);
  await settle();
  assert.deepEqual([study.isLooking, searcher.requests.length], [true, 2]);
  study.look(0);
  assert.deepEqual([study.isLooking, searcher.restarts], [false, 2]);
  study.look(1);
  rules.status["e2e4 e7e5"] = "checkmate";
  study.open();
  await rules.answer();
  study.play("e7e5");
  await rules.answer();
  assert.equal(study.at.position.status, "checkmate");
  assert.equal(study.isLooking, false);
});

test("a game that goes on does not lead an open study away", async () => {
  const { study, rules } = start({ moves: ["e2e4"] });
  study.open();
  await rules.answer();
  study.play("d7d5");
  await rules.answer();
  study.follow(["e2e4", "e7e5"], position(["e2e4", "e7e5"]));
  assert.equal(study.at.move, "d7d5");
  assert.deepEqual(study.tree.game.map(({ san }) => san), ["E2E4", "E7E5"]);
  assert.deepEqual(study.tree.game[0].children.map(({ move }) => move), ["e7e5", "d7d5"]);
  study.close();
  assert.deepEqual([study.at.move, study.shown.move], ["e7e5", "e7e5"]);
  // Taking a move back takes the study along.
  study.follow([]);
  assert.equal(study.at, study.tree.root);
  // And another game begins empty.
  study.follow(["d2d4"], position(["d2d4"]));
  study.reset();
  assert.deepEqual([study.tree.game, study.at], [[], study.tree.root]);
});

test("another game can be opened while one is being played", async () => {
  const { study, rules } = start({ moves: ["e2e4"] });
  const other = new MoveTree();
  other.follow(["d2d4", "d7d5", "b1c3"], ["d4", "d5", "Nc3"]);
  study.open(other, other.game[1]);
  await rules.answer();
  assert.deepEqual([study.at.move, study.shown.move], ["d7d5", "d7d5"]);
  // The game that is being played goes on behind it.
  study.follow(["e2e4", "e7e5"], position(["e2e4", "e7e5"]));
  assert.equal(study.at.move, "d7d5");
  assert.deepEqual(study.tree.game.length, 3);
  study.close();
  assert.deepEqual([study.at.move, study.tree === study.playing], ["e7e5", true]);
});

test("what a review has seen need not be looked at again", async () => {
  const { study, rules, searcher } = start({ moves: ["e2e4", "e7e5"], lines: 1 });
  for (const node of study.tree.game) node.checked = { chances: 50 };
  study.open();
  await rules.answer();
  // The moves judged while playing are no review of the game.
  assert.equal(searcher.commands.at(-1), "analyse 1 0 20000 e2e4 e7e5");
  for (const node of study.tree.game) node.verdict = { loss: 0, label: "best" };
  const { length } = searcher.requests;
  study.previous();
  await settle();
  assert.deepEqual([study.isLooking, searcher.requests.length], [false, length]);
  // Unless several lines are wanted, or it is a position of its own.
  study.look(3);
  await settle();
  assert.equal(searcher.commands.at(-1), "analyse 3 0 20000 e2e4");
  study.look(1);
  study.play("d7d5");
  await rules.answer();
  assert.equal(searcher.commands.at(-1), "analyse 1 0 20000 e2e4 d7d5");
});

test("failures are told and can be overcome", async () => {
  const { study, rules, searcher } = start({ moves: ["e2e4"], lines: 1 });
  study.open();
  rules.waiting.shift().reject(new EngineFailure("load", "HTTP 503"));
  await settle();
  assert.equal(study.failure.reason, "load");
  study.retry();
  assert.equal(study.failure, null);
  await rules.answer();
  assert.notEqual(study.tree.root.position, null);
  searcher.requests.at(-1).reject(new EngineFailure("crash", "unreachable"));
  await settle();
  assert.deepEqual([study.failure.reason, study.isLooking], ["crash", false]);
  study.retry();
  await settle();
  assert.deepEqual([study.failure, study.isLooking, searcher.requests.length], [null, true, 2]);
});
