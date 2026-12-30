// Looking for the best moves in a position, live: what the engine has found so
// far is passed on while it goes on searching.

import { Cancelled } from "./engine.js";

// How the engine's commands name a game: `moves` from the position `fen`, or
// from the usual one if that is null.
export const gameWords = ({ fen = null, moves = [] }) => (fen ? `fen ${fen} moves ` : "") + moves.join(" ");

// Reads a line of the engine's analysis (see `analyse` in web/src/lib.rs).
// The score is white's view, either { cp } or { mate }.
export function parseLine(text) {
  const [head, line] = text.split(" pv ");
  const words = head.split(" ");
  const after = (name) => words[words.indexOf(name) + 1];
  const number = (name) => Number(after(name));
  const kind = after("score");
  const [uci, san] = line.split(" san ").map((moves) => moves.split(" "));
  return {
    number: number("line"),
    depth: number("depth"),
    nodes: number("nodes"),
    time: number("time"),
    score: { [kind]: number(kind) },
    uci,
    san,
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
