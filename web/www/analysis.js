// Looking for the best moves in a position, live: what the engine has found so
// far is passed on while it goes on searching.

import { Cancelled } from "./engine.js";

// How the engine's commands name a game: `moves` from the position `fen`, or
// from the usual one if that is null.
export const gameWords = ({ fen = null, moves = [] }) => (fen ? `fen ${fen} moves ` : "") + moves.join(" ");

// Reads a line that the engine has found: `<words> pv <moves> san <moves>`, the
// words being names and their values. The score is white's view, either { cp }
// or { mate }.
function parseMoves(text) {
  const [head, line] = text.split(" pv ");
  const words = head.split(" ");
  const number = (name) => Number(words[words.indexOf(name) + 1]);
  const kind = words[words.indexOf("score") + 1];
  const [uci, san] = line.split(" san ").map((moves) => moves.split(" "));
  return { score: { [kind]: number(kind) }, depth: number("depth"), uci, san, number };
}

// Reads a line of the engine's analysis (see `analyse` in web/src/lib.rs).
export function parseLine(text) {
  const { score, depth, uci, san, number } = parseMoves(text);
  return { number: number("line"), depth, nodes: number("nodes"), time: number("time"), score, uci, san };
}

// Reads the engine's answer to `explain` (see web/src/lib.rs): the best line,
// the one that begins with the move played, and what the reason is. `tactic`
// has a name and the pieces that take part, as in "Nf3", or is null.
export function parseExplanation(answer) {
  const fields = new Map(answer.split("\n").map((line) => [line.split(" ", 1)[0], line]));
  const words = (name) => fields.get(name)?.split(" ").slice(1) ?? null;
  const line = (name) => {
    const { score, depth, uci, san } = parseMoves(fields.get(name));
    return { score, depth, uci, san };
  };
  const [reason, ...numbers] = words("reason");
  const tactic = words("tactic");
  return {
    best: line("best"),
    played: line("played"),
    reason,
    // A number of moves until mate, or of pawns and of moves; or how the game
    // has ended.
    details: numbers.map((word) => (/^\d+$/.test(word) ? Number(word) : word)),
    tactic: tactic && { name: tactic[0], men: tactic.slice(1) },
    cause: words("cause")?.[0] ?? null,
  };
}

// One analysis at a time. Starting the next one, or stopping, ends the last
// one at once.
export class Analyst {
  #engine;
  // The analysis under way, if any.
  #current = null;

  constructor(engine) {
    this.#engine = engine;
  }

  get isRunning() {
    return this.#current !== null;
  }

  // Looks for the best `lines` moves in the position of `game` (see
  // `gameWords`), until so many nodes or milliseconds are used up; 0 stands for
  // no limit. `onUpdate` gets { lines, done }: the best lines so far, the best
  // one first. There are none if the game is over.
  start(game, { lines = 1, nodes = 0, time = 0 }, onUpdate) {
    this.stop();
    const task = {};
    this.#current = task;
    const found = [];
    const tell = (done) => onUpdate({ lines: found.filter(Boolean), done });
    this.#engine
      .ask(`analyse ${lines} ${nodes} ${time} ${gameWords(game)}`, (text) => {
        if (task !== this.#current) return;
        const line = parseLine(text);
        found[line.number - 1] = line;
        tell(false);
      })
      .then((answer) => {
        if (task !== this.#current) return;
        this.#current = null;
        if (answer.startsWith("error ")) throw new Error(answer.slice(6));
        tell(true);
      })
      .catch((error) => {
        if (error instanceof Cancelled) return;
        if (task === this.#current) this.#current = null;
        onUpdate({ lines: [], done: true, failure: error });
      });
  }

  stop() {
    if (!this.#current) return;
    this.#current = null;
    this.#engine.restart();
  }
}
