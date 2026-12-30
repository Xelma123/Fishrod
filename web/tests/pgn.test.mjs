import assert from "node:assert/strict";
import { test } from "node:test";

import { parseBoard, parseState, squareIndex, squareName } from "../www/chess.js";
import { pgnDate, writePgn } from "../www/pgn.js";

test("a game in PGN", () => {
  const tags = [["Event", 'The "Big" \\ one'], ["Date", pgnDate("2026-12-30")], ["Result", "0-1"]];
  assert.equal(
    writePgn(tags, ["f3", "e5", "g4", "Qh4#"], "0-1"),
    '[Event "The \\"Big\\" \\\\ one"]\n[Date "2026.12.30"]\n[Result "0-1"]\n\n1. f3 e5 2. g4 Qh4# 0-1\n'
  );
  assert.equal(writePgn([], [], "*"), "\n\n*\n");
  assert.equal(pgnDate(null), "????.??.??");
});

test("long games are broken into lines", () => {
  const text = writePgn([["Result", "*"]], new Array(120).fill("Nf3"), "*");
  const lines = text.split("\n\n")[1].trimEnd().split("\n");
  assert.ok(lines.length > 5 && lines.every((line) => line.length <= 80));
  assert.equal(lines.join(" ").split(" ").length, 60 + 120 + 1);
});

test("squares and positions", () => {
  for (const [name, index] of [["a1", 0], ["h1", 7], ["e4", 28], ["h8", 63]]) {
    assert.equal(squareIndex(name), index);
    assert.equal(squareName(index), name);
  }
  const board = parseBoard("r3k3/8/8/8/8/8/P7/4K2R w K - 0 1");
  assert.deepEqual([board[4], board[7], board[8], board[56], board[60], board[0]], ["wK", "wR", "wP", "bR", "bK", null]);
  assert.equal(board.filter(Boolean).length, 5);
  const state = parseState("fen 8/8/8/8/8/8/8/K1k5 b - - 0 1\nturn b\ncheck 0\nlegal \nstatus stalemate\nsan ");
  assert.deepEqual([state.turn, state.check, state.legal, state.status, state.san], ["b", false, [], "stalemate", []]);
  assert.throws(() => parseState("error illegal or unknown move 'e2e5'"), /e2e5/);
});
