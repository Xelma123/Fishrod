// A game against Fishrod: the moves played, the position they lead to and
// whose turn it is. No drawing here, so that it can be tested without a page.
//
// The engine knows the rules. Whenever the moves change, the game asks it for
// the new position, and until the answer is there nobody may move: the legal
// moves at hand still belong to the old position. Everything that changes the
// game goes through one place, `#change`, which first ends what was going on.
// So a move of the engine is only ever asked for once, and an answer that
// comes too late never reaches a game that it does not belong to.

import { IllegalGame, START_FEN, opposite, parseBoard, parseState, turnAfter } from "./chess.js";
import { Cancelled } from "./engine.js";
import { DEFAULT_LEVEL, LEVELS, levelOf } from "./levels.js";

const THINK_MS = 3000;
// The engine's move never appears sooner than this: the weaker levels answer
// within milliseconds, which feels abrupt.
const MIN_REPLY_MS = 600;
// How much worse than the best a move in the opening may be, in centipawns, so
// that games do not all open alike.
const VARIETY_CP = 10;

const MOVE = /^[a-h][1-8][a-h][1-8][qrbn]?$/;
const DATE = /^\d{4}-\d{2}-\d{2}$/;

const startPosition = () => ({
  fen: START_FEN,
  board: parseBoard(START_FEN),
  turn: "w",
  check: false,
  legal: [],
  status: "ongoing",
  san: [],
});

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// Tells one game from all others.
const newId = () => `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;

// The day it is here, as YYYY-MM-DD.
export function today(now = new Date()) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
}

export class Game {
  // The moves played, as the engine writes them ("e2e4", "e7e8q").
  moves = [];
  // The color of the human player, and which level of LEVELS the engine plays.
  player = "w";
  level = DEFAULT_LEVEL;
  resigned = false;
  id = newId();
  // The day the game began, or null if nobody knows.
  date = null;
  // The last position the engine has described; see `parseState`.
  position = startPosition();
  // Whether `position` is the one after `moves`.
  settled = false;
  // Whether the engine is working out its move.
  thinking = false;
  // Why the game cannot go on, if so: an error, often an EngineFailure.
  failure = null;

  #engine;
  #tell;
  #pause;
  #random;
  // Counts the changes; what was begun before the last one is out of date.
  #changes = 0;

  // `onChange` is called after everything that shows: with `{ moved }` when a
  // move has just been played, and with `{ ended: true }` when that, or
  // resigning, has ended the game.
  constructor(engine, onChange, { pause: wait = pause, random = Math.random } = {}) {
    this.#engine = engine;
    this.#tell = onChange;
    this.#pause = wait;
    this.#random = random;
  }

  get isOver() {
    return this.resigned || (this.settled && this.position.status !== "ongoing");
  }

  get isPlayersTurn() {
    return turnAfter(this.moves.length) === this.player;
  }

  get canMove() {
    return this.settled && !this.thinking && !this.isOver && this.isPlayersTurn;
  }

  get canTakeBack() {
    const first = this.player === "w" ? 0 : 1;
    return this.moves.length > first;
  }

  get canResign() {
    return !this.isOver;
  }

  // How the game ended, or null while it goes on: the reason ("resigned" or
  // the engine's word for it), the color that won or null, and the result as
  // PGN writes it.
  get result() {
    if (!this.isOver) return null;
    const won = (winner, reason) => ({ reason, winner, code: winner === "w" ? "1-0" : "0-1" });
    if (this.resigned) return won(opposite(this.player), "resigned");
    const { status, turn } = this.position;
    if (status === "checkmate") return won(opposite(turn), status);
    return { reason: status, winner: null, code: "1/2-1/2" };
  }

  // Starts a new game.
  begin({ player, level }) {
    this.#change(() => {
      this.moves = [];
      this.position = startPosition();
      this.player = player;
      this.level = level;
      this.resigned = false;
      this.id = newId();
      this.date = today();
      // What the last game's searches have found is of no use to this one.
      this.#engine.ask("newgame").catch(() => {});
    });
  }

  // Plays the human player's move, if it is one. Returns whether it was.
  play(move) {
    if (!this.canMove || !this.position.legal.includes(move)) return false;
    this.#change(() => this.moves.push(move), { moved: move });
    return true;
  }

  // Takes back the player's last move, along with the engine's answer.
  takeBack() {
    if (!this.canTakeBack) return;
    this.#change(() => {
      this.resigned = false;
      do {
        this.moves.pop();
      } while (!this.isPlayersTurn);
    });
  }

  resign() {
    if (!this.canResign) return;
    this.#change(
      () => {
        this.resigned = true;
      },
      { resigning: true }
    );
  }

  // Tries again after a failure.
  retry() {
    this.#engine.restart();
    this.#change(() => {});
  }

  // What to keep so that `resume` can go on with the game later.
  save() {
    const { id, moves, player, level, resigned, date, position } = this;
    return { id, moves: [...moves], player, level, resigned, date, fen: position.fen };
  }

  // Goes on with a saved game, or with a new one if there is none.
  resume(saved) {
    this.#change(() => {
      if (!saved || !Array.isArray(saved.moves)) {
        this.date = today();
        return;
      }
      this.moves = saved.moves.filter((move) => MOVE.test(move));
      this.player = saved.player === "b" ? "b" : "w";
      this.level = LEVELS.some((level) => level.id === saved.level) ? saved.level : DEFAULT_LEVEL;
      this.resigned = saved.resigned === true;
      this.date = DATE.test(saved.date) ? saved.date : null;
      if (typeof saved.id === "string") this.id = saved.id;
      // Something to look at until the engine has loaded.
      if (typeof saved.fen === "string" && saved.fen.split("/").length === 8) {
        this.position = { ...startPosition(), fen: saved.fen, board: parseBoard(saved.fen) };
      }
    });
  }

  // Changes the game with `edit` and carries on from there. `moved` is the
  // move just played, if that is what changed; `resigning` says that the
  // player gives up.
  #change(edit, { moved = null, resigning = false } = {}) {
    const begun = ++this.#changes;
    if (this.thinking) this.#engine.restart();
    this.thinking = false;
    this.settled = false;
    this.failure = null;
    edit();
    this.#tell({});
    const isCurrent = () => begun === this.#changes;
    this.#carryOn(isCurrent, moved, resigning).catch((error) => {
      if (!isCurrent() || error instanceof Cancelled) return;
      this.thinking = false;
      this.failure = error;
      this.#tell({});
    });
  }

  // Asks for the position, and for the engine's move if it is its turn.
  async #carryOn(isCurrent, moved, resigning) {
    for (;;) {
      const answer = await this.#engine.ask(`state ${this.moves.join(" ")}`);
      if (!isCurrent()) return;
      try {
        this.position = parseState(answer);
      } catch (error) {
        // Only a saved game can hold moves that are not legal.
        if (!(error instanceof IllegalGame) || this.moves.length === 0) throw error;
        this.moves = [];
        this.resigned = false;
        this.date = today();
        this.position = startPosition();
        continue;
      }
      this.settled = true;
      this.#tell({ moved, ended: this.isOver && (moved !== null || resigning) });
      if (this.isOver || this.isPlayersTurn) return;

      this.thinking = true;
      this.#tell({});
      moved = await this.#findMove();
      if (!isCurrent()) return;
      this.thinking = false;
      this.settled = false;
      this.moves.push(moved);
    }
  }

  async #findMove() {
    const seed = Math.floor(this.#random() * 2 ** 52);
    const { elo } = levelOf(this.level);
    const command = `play ${THINK_MS} ${VARIETY_CP} ${elo} ${seed} ${this.moves.join(" ")}`;
    const [answer] = await Promise.all([this.#engine.ask(command), this.#pause(MIN_REPLY_MS)]);
    const move = answer.split(" ")[1];
    if (!answer.startsWith("bestmove ") || !MOVE.test(move)) throw new Error(answer);
    return move;
  }
}
