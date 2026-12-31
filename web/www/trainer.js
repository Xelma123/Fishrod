// Working on one's own mistakes: a position from an earlier game is shown, and
// a better move than the one played then has to be found. No drawing here, so
// that it can be tested without a page.

import { gameWords, parseExplanation } from "./analysis.js";
import { parseState } from "./chess.js";
import { Cancelled } from "./engine.js";
import { schedule } from "./library.js";
import { whiteChances } from "./score.js";

// How many nodes the engine looks at to judge another move than its own.
const LOOK = 150_000;
// A move that gives away no more than this, in percent points, will do.
const GOOD_ENOUGH = 4;

export class Trainer {
  // The exercise being worked on, or null, and those that are still to come.
  exercise = null;
  waiting = [];
  // The position on the board (see `parseState`) and the move that led to it.
  position = null;
  last = null;
  // How things stand: "asking" for a move, "judging" the one that has been
  // tried, "wrong" (try again), "solved", or "shown" (the solution).
  state = "asking";
  // The last try: { move, san, why }, `why` telling what is wrong with it.
  attempt = null;
  // Whether the piece to move has been pointed out.
  isHinted = false;
  failure = null;

  #engine;
  #library;
  #tell;
  #today;
  // Whether it is no longer the first try.
  #isSpoiled = false;
  // Counts what has been begun; answers to anything earlier are out of date.
  #begun = 0;

  constructor({ engine, library, today }, onChange) {
    this.#engine = engine;
    this.#library = library;
    this.#today = today;
    this.#tell = onChange;
  }

  // Begins with the exercises that are due.
  open() {
    this.waiting = this.#library.due(this.#today());
    this.next();
  }

  // Goes on to the next exercise, if there is one.
  next() {
    this.exercise = this.waiting.shift() ?? null;
    this.position = this.last = this.attempt = this.failure = null;
    this.state = "asking";
    this.isHinted = false;
    this.#isSpoiled = false;
    this.#show(this.exercise?.moves ?? []);
  }

  // Tries a move.
  async play(move) {
    const { exercise } = this;
    if (!["asking", "wrong"].includes(this.state) || !this.position?.legal.includes(move)) return;
    const [best] = exercise.why.best.uci;
    if (move === best) {
      this.attempt = null;
      this.#finish("solved", move);
      return;
    }
    this.state = "judging";
    this.attempt = { move, san: null, why: null };
    if (!(await this.#show([...exercise.moves, move]))) return;
    const answer = await this.#ask(`explain ${LOOK} ${move} ${this.#game(exercise.moves)}`);
    if (answer === null) return;
    const why = parseExplanation(answer);
    this.attempt = { move, san: why.played.san[0], why };
    const ours = ({ score }) => (exercise.color === "w" ? whiteChances(score) : 100 - whiteChances(score));
    if (ours(why.best) - ours(why.played) <= GOOD_ENOUGH) {
      this.#finish("solved", move);
      return;
    }
    this.state = "wrong";
    this.#isSpoiled = true;
    this.#show(exercise.moves);
  }

  // Points out the piece to move.
  hint() {
    if (!["asking", "wrong"].includes(this.state)) return;
    this.isHinted = true;
    this.#isSpoiled = true;
    this.#tell({ moved: null });
  }

  // Gives up.
  reveal() {
    if (!["asking", "wrong"].includes(this.state)) return;
    this.#isSpoiled = true;
    this.attempt = null;
    this.#finish("shown", this.exercise.why.best.uci[0]);
  }

  retry() {
    this.failure = null;
    if (this.state === "judging") this.state = "asking";
    this.#show(this.exercise?.moves ?? []);
  }

  #finish(state, move) {
    this.state = state;
    this.#library.update(schedule(this.exercise, !this.#isSpoiled, this.#today()));
    this.#show([...this.exercise.moves, move]);
  }

  // Asks for the position after `moves` and shows it. Returns whether that has
  // come about.
  async #show(moves) {
    if (!this.exercise) {
      this.#begun++;
      this.#tell({ moved: null });
      return false;
    }
    const answer = await this.#ask(`state ${this.#game(moves)}`);
    if (answer === null) return false;
    const isTry = moves.length > this.exercise.moves.length && this.last !== moves.at(-1);
    this.position = parseState(answer);
    this.last = moves.at(-1) ?? null;
    this.#tell({ moved: isTry ? this.last : null });
    return true;
  }

  #game(moves) {
    return gameWords({ fen: this.exercise.fen, moves });
  }

  // The engine's answer, or null if it comes too late or not at all.
  async #ask(command) {
    const begun = ++this.#begun;
    this.#tell({ moved: null });
    try {
      const answer = await this.#engine.ask(command);
      if (begun !== this.#begun) return null;
      if (answer.startsWith("error ")) throw new Error(answer.slice(6));
      return answer;
    } catch (error) {
      if (begun === this.#begun && !(error instanceof Cancelled)) {
        this.failure = error;
        this.#tell({ moved: null });
      }
      return null;
    }
  }
}
