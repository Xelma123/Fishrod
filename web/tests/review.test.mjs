// Reviewing a game without an engine: a stand-in says what the test wants it
// to say about every position.

import assert from "node:assert/strict";
import { test } from "node:test";

import { parseExplanation } from "../www/analysis.js";
import { Cancelled, EngineFailure } from "../www/engine.js";
import { Reviewer, accuracy, isMistake, judge, packReview, summarize, unpackReview } from "../www/review.js";
import { MoveTree } from "../www/tree.js";
import { reasonText, verdictText } from "../www/words.js";

const settle = () => new Promise((resolve) => setImmediate(resolve));

const SAN = { e2e4: "e4", e7e5: "e5", d1h5: "Qh5", b8c6: "Nc6", f1c4: "Bc4", g8f6: "Nf6", h5f7: "Qxf7#", g7g6: "g6", g1f3: "Nf3", d2d4: "d4" };
const san = (moves) => moves.map((move) => SAN[move] ?? move).join(" ");

const GAME = ["e2e4", "e7e5", "d1h5", "b8c6", "f1c4", "g8f6", "h5f7"];

// What the engine says after so many moves of that game, first at a glance:
// the best move and the second best, with white's view of both in centipawns.
const GLANCES = [
  [["e2e4", 30], ["d2d4", 25]],
  [["e7e5", 30], ["g8f6", 40]],
  [["g1f3", 30], ["d2d4", 10]],
  [["b8c6", -20], ["g7g6", 300]],
  [["f1c4", 0], ["g1f3", -80]],
  [["g7g6", -10], ["d8e7", 500]],
  [["h5f7", "mate 1"], ["g1f3", 0]],
];

class StandIn {
  asked = [];
  restarts = 0;
  // Answers wait as long as this is not null.
  waiting = null;
  // How much moves offer, by their number in the game.
  offers = {};

  async ask(command) {
    this.asked.push(command);
    if (this.waiting) await new Promise((resolve, reject) => this.waiting.push({ resolve, reject }));
    const words = command.trim().split(" ");
    const moves = words.slice({ explain: 3, analyse: 4 }[words[0]] ?? 1);
    if (words[0] === "sacrifice") return String(this.offers[moves.length] ?? 0);
    if (words[0] === "state") {
      const status = moves.length === GAME.length ? "checkmate" : "ongoing";
      return `fen 8/8/8/8/8/8/8/8 b - - 0 4\nturn b\ncheck 1\nlegal \nstatus ${status}\nsan ${san(moves)}`;
    }
    const score = (value) => (typeof value === "string" ? value : `cp ${value}`);
    if (words[0] === "analyse") {
      const line = ([move, value], i) => `line ${i + 1} depth 9 score ${score(value)} nodes 9 time 1 pv ${move} a2a3 san ${san([move])} a3`;
      return GLANCES[moves.length].map(line).join("\n");
    }
    if (words[2] === "g8f6") {
      return "best score cp -15 depth 14 pv g7g6 san g6\nplayed score mate 1 depth 14 pv g8f6 h5f7 san Nf6 Qxf7#\nreason mated 1\ntactic other";
    }
    return `best score cp 28 depth 14 pv g1f3 san Nf3\nplayed score cp 20 depth 14 pv ${words[2]} b8c6 san ${san([words[2]])} Nc6\nreason quiet 0`;
  }

  restart() {
    this.restarts++;
    const requests = this.waiting ?? [];
    this.waiting = this.waiting && [];
    for (const { reject } of requests) reject(new Cancelled("restarted"));
  }
}

function start(moves = GAME) {
  const tree = new MoveTree();
  tree.follow(moves, moves.map((move) => SAN[move]));
  const engine = new StandIn();
  const progress = [];
  const reviewer = new Reviewer(engine, () => progress.push(reviewer.progress));
  return { tree, engine, reviewer, progress };
}

test("a whole game is judged", async () => {
  const { tree, engine, reviewer, progress } = start();
  await reviewer.review(tree, "w");
  assert.equal(reviewer.failure, null);
  assert.deepEqual(
    tree.game.map(({ verdict }) => verdict.label),
    ["best", "best", "excellent", "only", "best", "blunder", "only"]
  );
  // From the end to the beginning; the end itself needs no search.
  assert.equal(engine.asked[0], `state ${GAME.join(" ")}`);
  const glances = engine.asked.filter((command) => command.startsWith("analyse"));
  assert.deepEqual(glances.map((command) => command.trim().split(" ").length - 4), [6, 5, 4, 3, 2, 1, 0]);
  // What looked like a mistake was looked at again, with the position before
  // it: white's first, though it came later.
  const explained = engine.asked.filter((command) => command.startsWith("explain"));
  assert.deepEqual(explained.map((command) => command.split(" ")[2]), ["d1h5", "g8f6"]);
  assert.equal(explained[1], "explain 200000 g8f6 e2e4 e7e5 d1h5 b8c6 f1c4");
  // Its result counts: the queen's move was not so bad.
  assert.equal(tree.game[2].checked.score.cp, 20);
  assert.equal(tree.game[1].checked.score.cp, 28);
  assert.equal(tree.game[5].checked.uci[0], "h5f7");
  assert.equal(tree.game[6].checked.chances, 100);
  assert.deepEqual(tree.game.map(isMistake), [false, false, false, false, false, true, false]);
  // It only ever comes nearer to its end.
  const steps = progress.slice(0, -1);
  assert.ok(steps.every((step, i) => i === 0 || step >= steps[i - 1]) && steps.at(-1) === 1);
  assert.equal(progress.at(-1), null);

  const summary = summarize(tree);
  assert.deepEqual(summary.b.counts, { best: 1, only: 1, blunder: 1 });
  assert.ok(summary.w.accuracy > 98 && summary.b.accuracy < 60);
});

test("a sound sacrifice is brilliant, after a longer look", async () => {
  const { tree, engine, reviewer } = start();
  // So do the queen's move, which something else was better than, and black's
  // blunder.
  engine.offers = { 3: 9, 5: 3, 6: 2 };
  await reviewer.review(tree, "w");
  assert.deepEqual(
    tree.game.map(({ verdict }) => verdict.label),
    ["best", "best", "excellent", "only", "brilliant", "blunder", "only"]
  );
  const looks = engine.asked.filter((command) => command.startsWith("analyse 2 200000 "));
  assert.ok(looks.length >= 2 && looks.length <= 4, "only where something was offered");
  assert.deepEqual(summarize(tree).w.counts, { best: 1, excellent: 1, brilliant: 1, only: 1 });
  assert.match(verdictText(tree.game[4]).text, /^Taş feda ediyor ve feda doğru\. Beklenen devam: /);
  // It is stored with the game.
  const again = new MoveTree();
  again.follow(GAME, GAME.map((move) => SAN[move]));
  unpackReview(again, packReview(tree));
  assert.deepEqual(again.game.map(({ verdict }) => verdict), tree.game.map(({ verdict }) => verdict));
});

test("moves are judged while the game is being played", async () => {
  const { tree, engine, reviewer } = start(GAME.slice(0, 1));
  const names = GAME.map((move) => SAN[move]);
  const labels = ({ game }) => game.map(({ verdict }) => verdict?.label ?? null);
  const play = async (count) => {
    tree.follow(GAME.slice(0, count), names);
    await reviewer.follow(tree, tree.end, "b");
    return labels(tree).at(-1);
  };
  // Of the opponent's moves nothing is told, though they are looked at.
  assert.equal(await play(1), null);
  assert.notEqual(tree.end.checked, null);
  assert.equal(await play(2), "best");
  assert.equal(await play(3), null);
  assert.ok(engine.asked.every((command) => !command.startsWith("explain")));
  assert.equal(await play(4), "only");
  // Unless they are brilliant.
  engine.offers = { 5: 3 };
  assert.equal(await play(5), "brilliant");
  assert.equal(await play(6), "blunder");
  assert.equal(tree.end.why.reason, "mated");
  assert.equal(engine.restarts, 0, "it stays ready for the next move");

  // All of this is still there when the page is opened again.
  const again = new MoveTree();
  again.follow(GAME.slice(0, 6), names);
  unpackReview(again, packReview(tree), "b");
  assert.deepEqual(labels(again), [null, "best", null, "only", "brilliant", "blunder"]);
  assert.deepEqual(labels(again), labels(tree));
  // What was never looked at is left out.
  unpackReview(again, packReview(tree).slice(0, 4), "b");
  assert.deepEqual(labels(again), [null, "best", null, null, null, null]);

  // The review of the whole game only has to look at what is missing.
  const { length } = engine.asked;
  await reviewer.review(tree);
  assert.ok(labels(tree).every((label) => label !== null));
  assert.ok(engine.asked.slice(length).every((command) => !/^(analyse 2 6|sacrifice)/.test(command)));
});

test("a move whose judgement is cut short has no verdict", async () => {
  const { tree, engine, reviewer } = start(GAME.slice(0, 6));
  await reviewer.follow(tree, tree.end.parent, "b");
  // The blunder has been glanced at when the player looks at something else.
  const { ask } = engine;
  engine.ask = async (command) => {
    if (command.startsWith("explain")) reviewer.stop();
    return ask.call(engine, command);
  };
  await reviewer.follow(tree, tree.end, "b");
  assert.notEqual(tree.end.checked, null);
  assert.equal(tree.end.verdict, null);
  // Later it is finished.
  engine.ask = ask;
  await reviewer.follow(tree, tree.end, "b");
  assert.equal(tree.end.verdict.label, "blunder");

  // A move that has been taken back is of no interest any more.
  const gone = tree.end;
  tree.follow(GAME.slice(0, 4));
  gone.verdict = null;
  await reviewer.follow(tree, gone, "b");
  assert.equal(gone.verdict, null);
  // And an engine that breaks down is no reason to stop playing.
  engine.ask = async () => {
    throw new EngineFailure("crash", "unreachable");
  };
  tree.end.verdict = tree.end.offer = null;
  await reviewer.follow(tree, tree.end, "b");
  assert.deepEqual([tree.end.verdict, reviewer.failure, reviewer.progress], [null, null, null]);
});

test("looks that contradict each other are taken again", async () => {
  const { tree, engine, reviewer } = start(GAME.slice(0, 2));
  // The engine's own first move suddenly changes the chances.
  engine.ask = async (command) => {
    engine.asked.push(command);
    const [name, , nodes, , ...moves] = command.trim().split(" ");
    if (name === "state") return "fen 8/8/8/8/8/8/8/8 w - - 0 1\nturn w\ncheck 0\nlegal a2a3\nstatus ongoing\nsan e4 e5";
    const isGlance = Number(nodes) < 200_000;
    const [move, score] = [["e2e4", isGlance ? 0 : 300], ["e7e5", 300], ["g1f3", 300]][moves.length];
    return `line 1 depth 9 score cp ${score} nodes 9 time 1 pv ${move} san x`;
  };
  await reviewer.review(tree);
  assert.equal(reviewer.failure, null);
  const again = engine.asked.filter((command) => command.startsWith("analyse 2 200000 "));
  assert.deepEqual(again.map((command) => command.trim()), ["analyse 2 200000 0 e2e4", "analyse 2 200000 0"]);
  assert.equal(tree.root.checked.score.cp, 300);
});

test("a game that went on is only reviewed from there", async () => {
  const { tree, engine, reviewer } = start(GAME.slice(0, 4));
  await reviewer.review(tree);
  const { length } = engine.asked;
  tree.follow(GAME, GAME.map((move) => SAN[move]));
  assert.equal(summarize(tree), null, "not complete any more");
  await reviewer.review(tree);
  const later = engine.asked.slice(length).filter((command) => command.startsWith("analyse"));
  assert.equal(later.length, 2);
  assert.notEqual(summarize(tree), null);
});

test("a game that goes on during its review does no harm", async () => {
  const { tree, engine, reviewer } = start(GAME.slice(0, 5));
  const { ask } = engine;
  engine.ask = (command) => {
    if (command === "analyse 2 60000 0 e2e4 e7e5") tree.follow(GAME, GAME.map((move) => SAN[move]));
    return ask.call(engine, command);
  };
  assert.equal(await reviewer.review(tree), true);
  assert.deepEqual([reviewer.failure, summarize(tree)], [null, null]);
  assert.deepEqual(tree.game.map(({ verdict }) => verdict !== null), [true, true, true, true, true, false, false]);
  engine.ask = ask;
  assert.equal(await reviewer.review(tree), true);
  assert.notEqual(summarize(tree), null);
});

test("a review can be stopped, and begun again", async () => {
  const { tree, engine, reviewer } = start();
  engine.waiting = [];
  const review = reviewer.review(tree);
  await settle();
  assert.equal(reviewer.progress, 0);
  reviewer.stop();
  await review;
  assert.deepEqual([reviewer.progress, reviewer.failure, engine.restarts], [null, null, 1]);
  assert.equal(engine.asked.length, 1);
  engine.waiting = null;
  await reviewer.review(tree);
  assert.notEqual(summarize(tree), null);
});

test("a failure ends the review and is told", async () => {
  const { tree, engine, reviewer } = start();
  engine.waiting = [];
  const review = reviewer.review(tree);
  await settle();
  engine.waiting[0].reject(new EngineFailure("crash", "unreachable"));
  await review;
  assert.deepEqual([reviewer.progress, reviewer.failure.reason], [null, "crash"]);
});

test("moves are judged by the chances they give away", () => {
  const verdict = (before, after, { best = "a2a3", second = null, ply = 1, last = null, offer = 0, isSure = true } = {}) => {
    const parent = { move: last, checked: { chances: before, uci: [best], second, isSure } };
    return judge({ ply, move: "d2d4", parent, offer, checked: { chances: after, isSure } });
  };
  assert.deepEqual([55, 52, 48, 42, 30].map((after) => verdict(55, after).label), ["excellent", "good", "inaccuracy", "mistake", "blunder"]);
  // Black's chances are the other way round.
  assert.equal(verdict(45, 75, { ply: 2 }).loss, 30);
  assert.equal(verdict(45, 30, { ply: 2 }).loss, 0);
  // The engine's own choice costs nothing, whatever it says afterwards.
  assert.deepEqual(verdict(60, 50, { best: "d2d4" }), { loss: 0, label: "best" });
  assert.equal(verdict(60, 60, { best: "d2d4", second: 40 }).label, "only");
  // A sacrifice is brilliant if nothing else was as good, and if the game was
  // not won without it and is not lost with it.
  const offered = (before, after, more) => verdict(before, after, { offer: 3, ...more }).label;
  assert.equal(offered(60, 60, { best: "d2d4", second: 54 }), "brilliant");
  assert.equal(offered(60, 60, { best: "d2d4", second: 57 }), "best", "not needed");
  assert.equal(offered(60, 59), "excellent", "not needed either");
  assert.equal(offered(50, 58), "brilliant", "better than the engine thought");
  assert.equal(offered(60, 52), "inaccuracy");
  assert.equal(offered(40, 40, { best: "d2d4", second: 20 }), "only", "lost with it");
  assert.equal(offered(98, 98, { best: "d2d4", second: 90 }), "best", "won without it");
  assert.equal(offered(100, 100, { best: "d2d4", second: 60 }), "brilliant");
  assert.equal(offered(60, 60, { best: "d2d4" }), "best", "the only legal move");
  assert.equal(offered(60, 60, { best: "d2d4", second: 50, isSure: false }), "best", "only glanced at");
  // Not when it only takes back.
  assert.equal(verdict(60, 60, { best: "d2d4", second: 40, last: "e5d4" }).label, "best");
});

test("accuracy", () => {
  assert.equal(accuracy([]), null);
  assert.equal(accuracy([0, 0]), 100);
  assert.ok(Math.abs(accuracy([22]) - 100 / Math.E) < 1e-9);
  // One blunder among good moves is felt.
  const one = accuracy([...new Array(19).fill(0), 60]);
  assert.ok(one > 60 && one < 90, one);
});

const LINES = "best score cp 35 depth 9 pv g1f3 b8c6 san Nf3 Nc6\nplayed score cp -280 depth 9 pv b1c3 d8d5 e4d5 c6b4 d5d6 a7a6 san Nc3 Qxd5+ exd5 Nb4 d6 a6";
const reason = (text) => reasonText(parseExplanation(`${LINES}\nreason ${text}`), 55, 25);

test("explanations are read", () => {
  const { best, played, ...rest } = parseExplanation(`${LINES}\nreason loses 3 1\ntactic fork Nc7 Ke8 Ra8\ncause moved`);
  assert.deepEqual([best.score, best.san], [{ cp: 35 }, ["Nf3", "Nc6"]]);
  assert.deepEqual(played.uci.slice(0, 2), ["b1c3", "d8d5"]);
  assert.deepEqual(rest, { reason: "loses", details: [3, 1], tactic: { name: "fork", men: ["Nc7", "Ke8", "Ra8"] }, cause: "moved" });
});

test("every reason has its words", () => {
  for (const [text, words] of [
    ["loses 3 1\ntactic capture Nd5\ncause moved", "At d5'te alınabiliyor: Vxd5+."],
    ["loses 3 1\ntactic capture Bc6\ncause ignored", "c6'daki fil zaten tehdit altındaydı: Vxd5+ ile alınıyor."],
    ["loses 1 1\ntactic capture Pe4\ncause uncovered", "Bu hamleden sonra e4'teki piyon korumasız: Vxd5+."],
    ["misses 5 1\ntactic capture Rh8", "Kaçan fırsat: h8'deki kale alınabiliyor: Af3."],
    ["loses 5 3\ntactic fork Nc7 Ke8 Qd5 Ra8", "Vxd5+ çatal: şah, vezir ve kale aynı anda saldırı altında."],
    ["loses 9 3\ntactic skewer K Qe8", "Vxd5+ şiş: öndeki şah çekilince arkadaki vezir alınıyor."],
    ["loses 3 3\ntactic pin Ne7", "e7'deki at açmazda, kaçamıyor: Vxd5+."],
    ["loses 6 3\ntactic discovery Q Qd8", "Vxd5+ arkadaki vezir için yolu açıyor, d8'deki vezir alınıyor."],
    ["loses 9 3\ntactic discovered-check R Qa7", "Vxd5+ açarak şah: şah kaçarken a7'deki vezir alınıyor."],
    ["loses 3 3\ntactic defender N Bd5", "Vxd5+ koruyan atı alıyor, sonra d5'teki fil gidiyor."],
    ["loses 3 3\ntactic trapped Bb3", "b3'teki fil kapana kısılıyor: Vxd5+."],
    ["loses 1 3\ntactic trapped Pc6", "c6'daki piyon korunamıyor: Vxd5+."],
    ["loses 8 3\ntactic promotion a1", "Piyon durdurulamıyor, a1'de terfi ediyor: Vxd5+ exd5 Ab4."],
    ["loses 4 2\ntactic other", "Devamında 4 piyon değerinde materyal kaybediliyor: Vxd5+ exd5 Ab4."],
    ["misses 1 2\ntactic other", "Kaçan fırsat: Af3 Ac6 devamı bir piyon kazandırıyordu."],
    ["mated 1\ntactic back-rank", "Tek hamlede mat geliyor: Vxd5+. Koridor matı: şah kendi taşlarının arkasında sıkışıyor."],
    ["misses-mate 3\ntactic other", "3 hamlede mat vardı: Af3 Ac6."],
    ["ends stalemate", "Pat: oyun berabere bitti."],
    ["quiet 0", "Taş kaybı yok, ama karşı taraf öne geçiyor. Beklenen devam: Vxd5+ exd5 Ab4."],
    ["quiet 3", "Karşı taraf öne geçiyor. Beklenen devam: Vxd5+ exd5 Ab4."],
  ]) {
    assert.equal(reason(text), words);
  }
});

test("a move is described with its better alternative", async () => {
  const { tree, reviewer } = start();
  await reviewer.review(tree);
  const texts = tree.game.map(verdictText);
  assert.deepEqual(texts[0], { title: "En iyi hamle", text: "Fishrod da bunu oynardı.", better: null });
  assert.equal(texts[2].better, "Nf3");
  assert.deepEqual(texts[5], { title: "Büyük hata", text: "Tek hamlede mat geliyor: Vxf7#.", better: "g6" });
});
