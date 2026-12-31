import assert from "node:assert/strict";
import { test } from "node:test";

import { inTurkish, moveNumber } from "../www/chess.js";
import { barOf } from "../www/evaluation.js";
import { finalScore, scoreText, verdict, whiteChances } from "../www/score.js";
import { MoveTree } from "../www/tree.js";

const moves = (nodes) => nodes.map(({ move }) => move);

test("the game's moves come first, whatever else is tried", () => {
  const tree = new MoveTree();
  assert.deepEqual([tree.game, tree.end], [[], tree.root]);
  tree.follow(["e2e4", "e7e5"], ["e4", "e5"]);
  const [e4, e5] = tree.game;
  assert.deepEqual([e4.san, e5.san], ["e4", "e5"]);
  assert.equal(tree.end, e5);
  // Alternatives: at a move of the game, and after its end.
  const c5 = tree.add(e4, "c7c5", "c5");
  const nf3 = tree.add(e5, "g1f3");
  const nc6 = tree.add(nf3, "b8c6");
  assert.deepEqual(moves(tree.game), ["e2e4", "e7e5"]);
  assert.deepEqual(tree.path(nc6), ["e2e4", "e7e5", "g1f3", "b8c6"]);
  assert.deepEqual(tree.path(tree.root), []);
  assert.equal(tree.lineEnd(e4), nc6);
  assert.equal(tree.lineEnd(c5), c5);
  // The same move again is the same node; its name is filled in.
  assert.equal(tree.add(e5, "g1f3", "Nf3"), nf3);
  assert.equal(nf3.san, "Nf3");
});

test("a game that goes on keeps what was tried", () => {
  const tree = new MoveTree();
  tree.follow(["e2e4"], ["e4"]);
  const [e4] = tree.game;
  const c5 = tree.add(e4, "c7c5", "c5");
  const e5 = tree.add(e4, "e7e5", "e5");
  tree.add(e5, "g1f3", "Nf3");
  // The second alternative is then played. The names may come later.
  tree.follow(["e2e4", "e7e5", "f1c4"]);
  assert.deepEqual([tree.end.move, tree.end.san], ["f1c4", null]);
  tree.follow(["e2e4", "e7e5", "f1c4"], ["e4", "e5", "Bc4"]);
  assert.equal(tree.end.san, "Bc4");
  assert.deepEqual(moves(tree.game), ["e2e4", "e7e5", "f1c4"]);
  assert.deepEqual(moves(e4.children), ["e7e5", "c7c5"]);
  assert.deepEqual(moves(e5.children), ["f1c4", "g1f3"]);
  assert.equal(tree.branch(c5), c5);
});

test("moves that are taken back are gone", () => {
  const tree = new MoveTree();
  tree.follow(["e2e4", "e7e5", "g1f3", "b8c6"], ["e4", "e5", "Nf3", "Nc6"]);
  const [e4, e5, nf3] = tree.game;
  const d4 = tree.add(e5, "d2d4", "d4");
  const nf6 = tree.add(nf3, "g8f6", "Nf6");
  tree.follow(["e2e4", "e7e5"], ["e4", "e5"]);
  assert.deepEqual(moves(tree.game), ["e2e4", "e7e5"]);
  assert.deepEqual([e4, d4, nf3, nf6].map((at) => tree.has(at)), [true, true, false, false]);
  // Another move instead.
  tree.follow(["e2e4", "e7e5", "f1c4"], ["e4", "e5", "Bc4"]);
  assert.deepEqual(moves(e5.children), ["f1c4", "d2d4"]);
  tree.follow([]);
  assert.deepEqual([tree.game, tree.has(e4), tree.has(tree.root)], [[], false, true]);
});

test("alternatives can be removed, each from where it begins", () => {
  const tree = new MoveTree();
  tree.follow(["d2d4"], ["d4"]);
  const [d4] = tree.game;
  const f5 = tree.add(d4, "f7f5");
  const g3 = tree.add(f5, "g2g3");
  const nf6 = tree.add(g3, "g8f6");
  // One within the other.
  const c4 = tree.add(f5, "c2c4");
  const e6 = tree.add(c4, "e7e6");
  assert.deepEqual([d4, nf6, g3, e6].map((at) => tree.branch(at)), [null, f5, f5, c4]);
  assert.equal(tree.remove(c4), f5);
  assert.deepEqual(moves(f5.children), ["g2g3"]);
  assert.equal(tree.remove(f5), d4);
  assert.deepEqual(d4.children, []);
});

test("moves are numbered from the start of the game", () => {
  const usual = new MoveTree();
  usual.follow(["e2e4", "e7e5", "g1f3"]);
  assert.deepEqual(usual.game.map(({ ply }) => ply), [1, 2, 3]);
  assert.deepEqual([1, 2, 3].map((ply) => moveNumber(ply, false)), ["1.", "", "2."]);
  assert.deepEqual([1, 2, 24].map((ply) => moveNumber(ply, true)), ["1.", "1…", "12…"]);
  // From a position in which black is to make the tenth move.
  const later = new MoveTree("4k3/8/8/8/8/8/8/4K2R b K - 3 10");
  later.follow(["e8e7", "e1g1"]);
  assert.deepEqual(later.game.map(({ ply }) => moveNumber(ply, true)), ["10…", "11."]);
});

test("scores as chances and as text", () => {
  assert.equal(whiteChances({ cp: 0 }), 50);
  assert.ok(whiteChances({ cp: 100 }) > 55 && whiteChances({ cp: 100 }) < 65);
  assert.ok(Math.abs(whiteChances({ cp: 250 }) + whiteChances({ cp: -250 }) - 100) < 1e-9);
  assert.deepEqual([whiteChances({ mate: 4 }), whiteChances({ mate: -1 })], [100, 0]);
  for (const [score, long, short] of [
    [{ cp: 35 }, "+0,35", "+0,3"],
    [{ cp: -120 }, "−1,20", "−1,2"],
    [{ cp: 0 }, "0,00", "0,0"],
    [{ cp: -3 }, "−0,03", "0,0"],
    [{ cp: 1240 }, "+12,40", "+12,4"],
    [{ mate: 3 }, "M3", "M3"],
    [{ mate: -12 }, "−M12", "−M12"],
  ]) {
    assert.equal(scoreText(score), long);
    assert.equal(scoreText(score, 1), short);
  }
  assert.equal(finalScore({ status: "checkmate", turn: "b" }).text, "1-0");
  assert.equal(finalScore({ status: "checkmate", turn: "w" }).chances, 0);
  assert.equal(finalScore({ status: "stalemate", turn: "w" }).chances, 50);
});

test("scores as a bar", () => {
  assert.deepEqual(barOf({ cp: 0 }), { chances: 50, text: "0,0", words: "Konum dengede, 0,00" });
  assert.deepEqual([barOf({ cp: 271 }).text, barOf({ cp: -271 }).text, barOf({ cp: -1240 }).text], ["2,7", "2,7", "12"]);
  // Only a mate fills it.
  assert.deepEqual([{ cp: 5000 }, { cp: -5000 }, { mate: 2 }, { mate: -2 }].map((score) => barOf(score).chances), [97, 3, 100, 0]);
  assert.equal(barOf({ mate: -2 }).text, "M2");
});

test("scores in words", () => {
  const read = [{ cp: 12 }, { cp: -45 }, { cp: 120 }, { cp: -399 }, { cp: 400 }, { mate: 3 }, { mate: -1 }].map(verdict);
  assert.deepEqual(read, [
    "Konum dengede",
    "Siyah biraz önde",
    "Beyaz üstün",
    "Siyah çok üstün",
    "Beyaz kazanıyor",
    "Beyaz 3 hamlede mat ediyor",
    "Siyah 1 hamlede mat ediyor",
  ]);
});

test("moves in Turkish", () => {
  const read = ["Nf3", "exd5", "Bb5+", "O-O-O", "e8=Q#", "Raxd1", "Kf2", "Qxb7"].map(inTurkish);
  assert.deepEqual(read, ["Af3", "exd5", "Fb5+", "O-O-O", "e8=V#", "Kaxd1", "Şf2", "Vxb7"]);
});
