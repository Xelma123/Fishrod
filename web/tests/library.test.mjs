// The library of games and the exercises, without a page and without the
// browser's database: stand-ins keep things in memory.

import assert from "node:assert/strict";
import { test } from "node:test";

import { Library, addDays, kindOf, schedule } from "../www/library.js";
import { dateOf, readGames, writePgn } from "../www/pgn.js";
import { unpackReview, summarize } from "../www/review.js";
import { openStores } from "../www/stores.js";
import { Trainer } from "../www/trainer.js";
import { MoveTree } from "../www/tree.js";

const settle = () => new Promise((resolve) => setImmediate(resolve));
const TODAY = "2026-12-31";

// Stores that only live as long as the test.
function memory() {
  const store = () => {
    const items = new Map();
    return {
      items,
      all: async () => structuredClone([...items.values()]),
      put: async (item) => void items.set(item.id, structuredClone(item)),
      delete: async (id) => void items.delete(id),
    };
  };
  return { games: store(), exercises: store() };
}

const why = (best, played, more = {}) => ({
  best: { score: { cp: 0 }, depth: 9, uci: [best], san: ["Best"] },
  played: { score: { cp: 0 }, depth: 9, uci: [played, "a7a6"], san: ["Bad", "a6"] },
  reason: "loses",
  details: [3, 1],
  tactic: { name: "capture", men: ["Nd4"] },
  cause: "moved",
  ...more,
});

// A reviewed game of four moves, in which white's second one was a blunder
// and black's second one an inaccuracy.
function reviewed() {
  const tree = new MoveTree();
  tree.follow(["e2e4", "e7e5", "g1f3", "b8c6"], ["e4", "e5", "Nf3", "Nc6"]);
  const chances = [50, 50, 50, 20, 27];
  const best = ["e2e4", "e7e5", "d2d4", "g8f6", "a2a3"];
  [tree.root, ...tree.game].forEach((node, i) => {
    node.checked = { chances: chances[i], score: { cp: 0 }, depth: 9, uci: [best[i]], san: ["x"], second: null, isSure: true };
  });
  tree.game[2].why = why("d2d4", "g1f3");
  tree.game[3].why = why("g8f6", "b8c6", { reason: "quiet", details: [0], tactic: null, cause: null });
  unpackReview(tree, [tree.root, ...tree.game].map(({ checked, why }) => ({ checked, why })));
  return tree;
}

const GAME = { id: "one", source: "fishrod", date: "2026-12-30", me: "w", level: "easy", result: "0-1", fen: null, moves: ["e2e4", "e7e5", "g1f3", "b8c6"], san: ["e4", "e5", "Nf3", "Nc6"] };

test("games are kept, and found again", async () => {
  const stores = memory();
  const library = new Library();
  await library.load(stores);
  await library.keep(GAME);
  await library.keep({ ...GAME, id: "older", date: "2025-01-01" });
  await library.keep({ ...GAME, id: "unknown", date: null });
  await library.keep({ ...GAME, id: "two" });
  const again = new Library();
  await again.load(stores);
  const ids = again.list.map(({ id }) => id);
  assert.deepEqual([...ids.slice(0, 2)].sort(), ["one", "two"]);
  assert.deepEqual(ids.slice(2), ["older", "unknown"]);
  assert.equal(again.games.get("one").review, null);
  await again.remove("one");
  assert.deepEqual([again.games.has("one"), stores.games.items.has("one")], [false, false]);
});

test("a game that is kept before the stores are open is not lost", async () => {
  const stores = memory();
  await stores.games.put({ ...GAME, result: "*", added: 1, review: [], accuracy: { w: 90, b: 80 } });
  const library = new Library();
  await library.keep(GAME);
  assert.equal(library.list.length, 1);
  await library.load(stores);
  const { result, added, accuracy } = library.games.get("one");
  assert.deepEqual([result, added, accuracy.w], ["0-1", 1, 90], "and neither is what was known");
  assert.equal(stores.games.items.get("one").result, "0-1");
});

test("the player's mistakes become exercises", async () => {
  const stores = memory();
  const library = new Library();
  await library.load(stores);
  const tree = reviewed();
  await library.keepReview(GAME, tree, TODAY);
  const [exercise, ...others] = library.due(TODAY);
  assert.equal(others.length, 0, "the opponent's are not the player's business");
  assert.deepEqual(
    [exercise.id, exercise.moves, exercise.played.uci, exercise.kind, exercise.chances],
    ["one/3", ["e2e4", "e7e5"], "g1f3", "moved", 50]
  );
  assert.deepEqual(library.due("2026-12-30"), []);
  assert.deepEqual(library.statistics(), { games: 1, kinds: [["moved", 1]] });
  // The review comes back with the game.
  const again = new MoveTree();
  again.follow(GAME.moves, GAME.san);
  unpackReview(again, stores.games.items.get("one").review);
  assert.deepEqual(summarize(again), summarize(tree));
  assert.equal(again.game[2].why.tactic.name, "capture");
  // Reviewing it once more does not begin the exercise anew.
  await library.update(schedule(exercise, true, TODAY));
  await library.keepReview(GAME, tree, TODAY);
  assert.deepEqual(library.due(TODAY), []);
  // Going on with the game makes another game of it.
  await library.keep({ ...GAME, moves: [...GAME.moves, "a2a3"] });
  assert.equal(library.games.get("one").review, null);
  await library.remove("one");
  assert.deepEqual([library.exercises.size, stores.exercises.items.size], [0, 0]);
});

test("exercises come back later and later", () => {
  assert.equal(addDays("2026-12-31", 1), "2027-01-01");
  assert.equal(addDays("2028-02-28", 1), "2028-02-29");
  let exercise = { stage: 0, due: TODAY };
  const days = [];
  while (exercise.due !== null) {
    exercise = schedule(exercise, true, exercise.due);
    days.push(exercise.due);
  }
  assert.deepEqual(days, ["2027-01-01", "2027-01-04", "2027-01-11", "2027-02-01", null]);
  // Forgotten: it begins again.
  assert.deepEqual(schedule({ stage: 3, due: TODAY }, false, TODAY), { stage: 0, due: "2027-01-01" });
});

test("mistakes are of different kinds", () => {
  const capture = { name: "capture" };
  for (const [reason, tactic, cause, kind] of [
    ["mated", { name: "other" }, null, "mate-allowed"],
    ["misses-mate", { name: "other" }, null, "mate-missed"],
    ["loses", capture, "ignored", "ignored"],
    ["loses", capture, null, "tactic"],
    ["loses", { name: "fork" }, null, "fork"],
    ["loses", { name: "pin" }, null, "tactic"],
    ["misses", capture, null, "capture-missed"],
    ["misses", { name: "fork" }, null, "tactic-missed"],
    ["ends", null, null, "draw"],
    ["quiet", null, null, "position"],
  ]) {
    assert.equal(kindOf({ reason, tactic, cause }), kind);
  }
});

// Answers the trainer's questions; `scores` are white's after the best move
// and after the one tried.
class StandIn {
  asked = [];
  scores = [0, 0];
  async ask(command) {
    this.asked.push(command);
    const words = command.split(" ").filter(Boolean);
    if (words[0] === "explain") {
      const [best, played] = this.scores;
      return `best score cp ${best} depth 9 pv d2d4 san d4\nplayed score cp ${played} depth 9 pv ${words[2]} a7a6 san Tried a6\nreason quiet 0`;
    }
    const moves = words.slice(1);
    return `fen 8/8/8/8/8/8/8/${moves.length} w - - 0 1\nturn w\ncheck 0\nlegal d2d4 g1f3 b1c3 f1c4\nstatus ongoing\nsan ${moves.join(" ")}`;
  }
}

async function trainer(count = 1) {
  const library = new Library();
  await library.load(memory());
  for (let i = 0; i < count; i++) await library.keepReview({ ...GAME, id: `game${i}` }, reviewed(), TODAY);
  const engine = new StandIn();
  const events = [];
  const trainer = new Trainer({ engine, library, today: () => TODAY }, (event) => events.push(event));
  trainer.open();
  await settle();
  return { library, engine, trainer, events };
}

test("the best move solves an exercise", async () => {
  const { library, engine, trainer: at, events } = await trainer(2);
  assert.deepEqual([at.state, at.last, at.waiting.length], ["asking", "e7e5", 1]);
  await at.play("a2a3");
  assert.equal(at.state, "asking", "not a legal move");
  await at.play("d2d4");
  await settle();
  assert.deepEqual([at.state, at.last, events.at(-1).moved], ["solved", "d2d4", "d2d4"]);
  assert.ok(engine.asked.every((command) => command.startsWith("state")));
  assert.equal(library.exercises.get(at.exercise.id).due, "2027-01-01");
  assert.equal(library.exercises.get(at.exercise.id).stage, 1);
  // Nothing more can be tried here.
  await at.play("g1f3");
  assert.equal(at.state, "solved");
  at.next();
  await settle();
  assert.equal(at.state, "asking");
  at.next();
  assert.deepEqual([at.exercise, at.position], [null, null]);
});

test("another good move will do, a bad one will not", async () => {
  const { library, engine, trainer: at } = await trainer();
  engine.scores = [100, 0];
  await at.play("g1f3");
  await settle();
  assert.deepEqual([at.state, at.attempt.san, at.last], ["wrong", "Tried", "e7e5"]);
  assert.equal(at.attempt.why.reason, "quiet");
  assert.equal(engine.asked.at(-2), "explain 150000 g1f3 e2e4 e7e5");
  engine.scores = [100, 80];
  await at.play("b1c3");
  await settle();
  assert.deepEqual([at.state, at.last], ["solved", "b1c3"]);
  // But not at the first try: it is asked again tomorrow.
  const { stage, due } = library.exercises.get(at.exercise.id);
  assert.deepEqual([stage, due], [0, "2027-01-01"]);
});

test("hints and solutions count as not solved", async () => {
  for (const [help, state] of [["hint", "asking"], ["reveal", "shown"]]) {
    const { library, trainer: at } = await trainer();
    at[help]();
    await settle();
    assert.equal(at.state, state);
    if (help === "hint") {
      assert.equal(at.isHinted, true);
      await at.play("d2d4");
    }
    await settle();
    assert.equal(at.last, "d2d4");
    assert.equal(library.exercises.get(at.exercise.id).stage, 0);
  }
});

test("a judgement that comes too late is not heard", async () => {
  const { engine, trainer: at } = await trainer(2);
  let answer;
  const { ask } = engine;
  engine.ask = (command) => (command.startsWith("explain") ? new Promise((resolve) => (answer = resolve)) : ask.call(engine, command));
  const tried = at.play("g1f3");
  await settle();
  assert.deepEqual([at.state, at.last], ["judging", "g1f3"]);
  at.next();
  await settle();
  answer(await ask.call(engine, "explain 1 g1f3"));
  await tried;
  assert.deepEqual([at.state, at.attempt, at.failure], ["asking", null, null]);
});

test("games of a PGN file", () => {
  const answer = "game 1-0\ntag White Ayşe K.\ntag Date 2026.12.31\nmoves e2e4 e7e5\nsan e4 e5\ngame *\ntag UTCDate 2025.01.02\nfen 4k3/8/8/8/8/8/8/4K2R b K - 3 10\nmoves \nsan \nproblem illegal move\n";
  const [first, second] = readGames(answer);
  assert.deepEqual([first.result, first.tags.get("White"), first.moves, first.fen, first.problem], ["1-0", "Ayşe K.", ["e2e4", "e7e5"], null, null]);
  assert.deepEqual([second.moves, second.fen, second.problem], [[], "4k3/8/8/8/8/8/8/4K2R b K - 3 10", "illegal move"]);
  assert.deepEqual([dateOf(first.tags), dateOf(second.tags), dateOf(new Map([["Date", "2026.??.??"]]))], ["2026-12-31", "2025-01-02", null]);
  assert.deepEqual(readGames(""), []);
  // Games that begin with black's move are numbered as they should be.
  assert.match(writePgn([], ["Ke7", "O-O", "Kd6"], "*", 19), /\n10\.\.\. Ke7 11\. O-O Kd6 \*\n$/);
});

// As much of IndexedDB as stores.js uses.
class Database {
  stores = new Map();
  open() {
    const request = {};
    const database = {
      createObjectStore: (name) => this.stores.set(name, new Map()),
      close() {},
      transaction: (name) => {
        const transaction = {};
        const items = this.stores.get(name);
        const done = (result) => {
          setImmediate(() => transaction.oncomplete());
          return { result };
        };
        transaction.objectStore = () => ({
          getAll: () => done([...items.values()]),
          put: (item) => done(items.set(item.id, item) && item.id),
          delete: (id) => done(void items.delete(id)),
        });
        return transaction;
      },
    };
    request.result = database;
    setImmediate(() => {
      if (this.stores.size === 0) request.onupgradeneeded();
      request.onsuccess();
    });
    return request;
  }
}

test("stores keep things in the browser's database", async () => {
  const factory = new Database();
  const { games } = await openStores(["games", "exercises"], factory);
  await games.put({ id: "a", n: 1 });
  await games.put({ id: "b", n: 2 });
  await games.delete("a");
  const again = await openStores(["games", "exercises"], factory);
  assert.deepEqual(await again.games.all(), [{ id: "b", n: 2 }]);
  assert.deepEqual(await again.exercises.all(), []);
});

test("the player is found in the games of a file", async () => {
  const { guessPlayer, namesIn, toGame } = await import("../www/importer.js");
  const pgn = (white, black, more = {}) => ({
    result: "1-0",
    tags: new Map(Object.entries({ White: white, Black: black, ...more })),
    fen: null,
    moves: ["e2e4"],
    san: ["e4"],
    problem: null,
  });
  const games = [pgn("Ayşe", "Can"), pgn("Deniz", "Ayşe"), pgn("Ayşe", "Ece")];
  assert.deepEqual(namesIn(games), ["Ayşe", "Can", "Deniz", "Ece"]);
  assert.equal(guessPlayer(games, []), "Ayşe");
  assert.equal(guessPlayer(games, ["Ece"]), "Ece", "known from earlier");
  assert.equal(guessPlayer(games.slice(0, 1), []), null, "one game does not tell");
  assert.deepEqual(namesIn([pgn("?", "")]), []);
  const game = toGame(pgn("Ayşe", "Can", { WhiteElo: "1450", BlackElo: "?", Date: "2026.12.31" }), "Can");
  assert.deepEqual([game.me, game.ratings, game.date, game.source], ["b", { w: "1450", b: null }, "2026-12-31", "pgn"]);
  // The same game again is the same game.
  assert.equal(toGame(pgn("Ayşe", "Can"), null).id, toGame(pgn("Ayşe", "Can"), "Can").id);
  assert.notEqual(toGame(pgn("Ayşe", "Can"), null).id, toGame(pgn("Ayşe", "Ece"), null).id);
});
