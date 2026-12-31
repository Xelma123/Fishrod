// Small helpers for squares, pieces and positions. The engine knows the rules
// of chess; this only reads and names what it says.

export const FILES = "abcdefgh";
export const START_FEN = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

// Squares are numbered from 0 (a1) along the ranks to 63 (h8).
export const squareName = (sq) => FILES[sq % 8] + (Math.floor(sq / 8) + 1);
export const squareIndex = (name) => FILES.indexOf(name[0]) + 8 * (Number(name[1]) - 1);
export const fromSquare = (move) => squareIndex(move.slice(0, 2));
export const toSquare = (move) => squareIndex(move.slice(2, 4));

export const opposite = (color) => (color === "w" ? "b" : "w");
// Whose turn it is after `count` moves from the starting position.
export const turnAfter = (count) => (count % 2 === 0 ? "w" : "b");

// How many moves both sides together have made when a FEN's position arises.
export function plyOf(fen) {
  const [, turn, , , , number] = fen.split(" ");
  return 2 * (Number(number ?? 1) - 1) + (turn === "b" ? 1 : 0);
}

// What stands before a move in a text: its number if it is white's, and if it
// is black's only where the text `begins`. White's moves have odd plies.
export function moveNumber(ply, begins) {
  if (ply % 2 === 1) return `${(ply + 1) / 2}.`;
  return begins ? `${ply / 2}…` : "";
}

// The pieces of a FEN by square: "wK", "bP" and so on, null where there is none.
export function parseBoard(fen) {
  const board = new Array(64).fill(null);
  fen
    .split(" ")[0]
    .split("/")
    .forEach((row, i) => {
      let sq = 8 * (7 - i);
      for (const char of row) {
        if (/\d/.test(char)) {
          sq += Number(char);
        } else {
          board[sq] = (char === char.toUpperCase() ? "w" : "b") + char.toUpperCase();
          sq++;
        }
      }
    });
  return board;
}

// The engine does not accept the moves of a game.
export class IllegalGame extends Error {}

// Reads the engine's answer to `state` (see web/src/lib.rs).
export function parseState(answer) {
  if (answer.startsWith("error ")) throw new IllegalGame(answer.slice(6));
  const fields = {};
  for (const line of answer.split("\n")) {
    const space = line.indexOf(" ");
    fields[line.slice(0, space)] = line.slice(space + 1);
  }
  const words = (text) => (text ? text.split(" ") : []);
  return {
    fen: fields.fen,
    board: parseBoard(fields.fen),
    turn: fields.turn,
    check: fields.check === "1",
    legal: words(fields.legal),
    status: fields.status,
    san: words(fields.san),
  };
}

// The letters that algebraic notation uses for the pieces in Turkish: Şah,
// Vezir, Kale, Fil and At.
const TURKISH = { K: "Ş", Q: "V", R: "K", B: "F", N: "A" };

// A move in algebraic notation as Turkish players write it. PGN files keep the
// English letters, which every program understands.
export const inTurkish = (san) => san.replace(/[KQRBN]/g, (letter) => TURKISH[letter]);
