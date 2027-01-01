// Looking at a game: its moves with the alternatives tried along the way,
// which of the positions is on the board, and what the engine finds there,
// live. No drawing here, so that it can be tested without a page.
//
// While the game is being played the study stays at its end and gets the
// positions from it. Once it is open it goes wherever it is told to, and asks
// for the positions itself. It can also be opened with another game.

import { gameWords } from "./analysis.js";
import { fromSquare, parseState, squareName, toSquare } from "./chess.js";
import { Cancelled } from "./engine.js";
import { summarize } from "./review.js";
import { MoveTree } from "./tree.js";

// How long the engine looks at one position, in milliseconds. What it finds
// later seldom matters, and phones should stay cool.
const LOOK_MS = 20_000;
// The engine begins a moment after a position has come up, so that leafing
// through a game does not start it for every move.
const DELAY_MS = 120;
// What it says before this depth changes too quickly to be worth showing.
const MIN_DEPTH = 6;

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const backwards = (move) => squareName(toSquare(move)) + squareName(fromSquare(move));

export class Study {
  // The game being played, and the one being looked at.
  #playing = new MoveTree();
  tree = this.#playing;
  // The node whose position is looked at.
  at = this.tree.root;
  // The last such node whose position was known: `at` itself, except for the
  // moment that the answer takes.
  shown = this.tree.root;
  isOpen = false;
  // Why the engine does not answer, if so: an error, often an EngineFailure.
  failure = null;

  #rules;
  #analyst;
  #tell;
  #pause;
  // The nodes whose positions have been asked for.
  #asked = new Set();
  // How many lines the engine is to look for, 0 for none, and whether it has
  // to rest nevertheless.
  #wanted = 0;
  #isResting = false;
  // What it is looking at: { node, wanted }, or null.
  #target = null;

  // `rules` is an engine that says which moves are legal, `analyst` looks for
  // the best ones. `onChange` is called with { found: true } when the analyst
  // has news about the position, and after everything else that shows with
  // { moved }: the move that led to the position shown, or null if it was not
  // one move.
  constructor({ rules, analyst }, onChange, { pause: wait = pause } = {}) {
    this.#rules = rules;
    this.#analyst = analyst;
    this.#tell = onChange;
    this.#pause = wait;
  }

  // Whether the engine is at work on the position.
  get isLooking() {
    return this.#target !== null;
  }

  // The tree of the game being played.
  get playing() {
    return this.#playing;
  }

  // Another game is being played from now on.
  reset() {
    this.#playing = new MoveTree();
    if (this.isOpen) return;
    this.tree = this.#playing;
    this.#stand(this.tree.root);
  }

  // Takes over the moves of the game being played. `position` is the one after
  // them, or null as long as it is not known.
  follow(moves, position = null) {
    const tree = this.#playing;
    tree.follow(moves, position?.san);
    if (position) tree.end.position = position;
    if (this.tree !== tree) return;
    if (this.isOpen) this.#describeGame();
    this.#stand(this.isOpen && tree.has(this.at) ? this.at : tree.end);
  }

  // Opens the game of a tree, the one being played unless told otherwise, at
  // one of its nodes.
  open(tree = this.#playing, node = tree.end) {
    this.isOpen = true;
    this.tree = tree;
    this.failure = null;
    this.#describeGame();
    this.#tell({ moved: this.#stand(node) });
  }

  // Goes back to the end of the game being played.
  close() {
    this.isOpen = false;
    this.tree = this.#playing;
    this.failure = null;
    this.#tell({ moved: this.#stand(this.tree.end) });
  }

  // Looks at the position after a node.
  go(node) {
    if (!this.isOpen || node === this.at) return;
    this.#describe(node);
    this.#tell({ moved: this.#stand(node) });
  }

  first() {
    this.go(this.tree.root);
  }

  previous() {
    this.go(this.at.parent ?? this.at);
  }

  next() {
    this.go(this.at.children[0] ?? this.at);
  }

  last() {
    this.go(this.tree.lineEnd(this.at));
  }

  // Tries a move in the position looked at, if it is one there. Returns
  // whether it was.
  play(move) {
    if (!this.isOpen || !this.at.position?.legal.includes(move)) return false;
    this.go(this.tree.add(this.at, move));
    return true;
  }

  // Goes along a line that the engine has found at a node, for `count` moves.
  walk(from, { uci, san }, count) {
    if (!this.isOpen || !this.tree.has(from)) return;
    let node = from;
    for (let i = 0; i < count; i++) node = this.tree.add(node, uci[i], san[i]);
    this.go(node);
  }

  // Removes the alternative looked at, and goes back to where it began.
  remove() {
    const branch = this.tree.branch(this.at);
    if (branch) this.go(this.tree.remove(branch));
  }

  // Lets the engine look for the best `lines` moves in every position that
  // comes up; 0 switches it off.
  look(lines) {
    this.#wanted = lines;
    this.#look();
  }

  // Makes the engine rest, or go on.
  rest(isResting) {
    this.#isResting = isResting;
    this.#look();
  }

  // Tries again after a failure.
  retry() {
    this.failure = null;
    if (this.isOpen) {
      this.#describeGame();
      this.#describe(this.at);
    }
    this.#look();
    this.#tell({ moved: null });
  }

  // Looks at a node; its position is shown as soon as it is known. Returns the
  // move that leads there from what was shown before, if it is one move.
  #stand(node) {
    const before = this.shown;
    this.at = node;
    if (node.position) this.shown = node;
    this.#look();
    if (this.shown === before) return null;
    if (node.parent === before) return node.move;
    return before.parent === node ? backwards(before.move) : null;
  }

  #describeGame() {
    this.#describe(this.tree.root);
    this.tree.game.forEach((node) => this.#describe(node));
  }

  // Asks for the position after a node, unless that has been done.
  async #describe(node) {
    if (node.position || this.#asked.has(node)) return;
    this.#asked.add(node);
    try {
      const { san, ...position } = parseState(await this.#rules.ask(`state ${gameWords(this.#game(node))}`));
      node.position = position;
      node.san ??= san.at(-1) ?? null;
      if (node === this.at) this.#tell({ moved: this.#stand(node) });
    } catch (error) {
      if (error instanceof Cancelled) return;
      this.failure = error;
      this.#tell({ moved: null });
    } finally {
      this.#asked.delete(node);
    }
  }

  // The game up to a node, as the engines want it.
  #game(node) {
    return { fen: this.tree.fen, moves: this.tree.path(node) };
  }

  // Sets the engine to work on the position looked at, or stops it if there is
  // nothing to do for it.
  async #look() {
    const node = this.at;
    const wanted = this.#isResting || node.position?.status !== "ongoing" ? 0 : this.#wanted;
    if (this.#target?.node === node && this.#target.wanted === wanted) return;
    this.#analyst.stop();
    this.#target = null;
    if (wanted === 0 || (node.found?.done && node.found.wanted >= wanted)) return;
    // A review of the whole game has looked at this position already.
    if (wanted === 1 && node.checked && summarize(this.tree)) return;
    const target = { node, wanted };
    this.#target = target;
    await this.#pause(DELAY_MS);
    if (target !== this.#target) return;
    this.#analyst.start(this.#game(node), { lines: wanted, time: LOOK_MS }, (update) => this.#learn(target, update));
  }

  // Keeps what the engine has found. What an earlier search has found stays
  // until this one has come as far.
  #learn({ node, wanted }, { lines, done, failure = null }) {
    if (done) this.#target = null;
    if (failure) this.failure = failure;
    const depth = lines[0]?.depth ?? 0;
    const { found } = node;
    if (depth > 0 && (done || depth >= MIN_DEPTH)) {
      const isNews = !found || wanted > found.wanted || depth >= found.lines[0].depth;
      node.found = isNews ? { lines, wanted, done } : { ...found, done };
    }
    this.#tell({ found: true });
  }
}
