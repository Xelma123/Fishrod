// Reviewing a game: how much of the winning chances every move gave away, what
// that makes of the move, and why. No drawing here, so that it can be tested
// without a page.
//
// The engine first glances at every position, from the end of the game to its
// beginning, so that what it has learned about later positions helps it with
// the earlier ones. The moves that look like mistakes then get a longer look,
// which also finds the reason (see `explain` in web/src/lib.rs).
//
// What it finds stays on the nodes of the game's tree (see tree.js):
// - `checked`, about the position after the move: { chances, score, depth, uci,
//   san, second, isSure }. The chances are white's in percent, `second` those
//   after the second best move or null; without a score the game is over.
//   `isSure` says that it was more than a glance.
// - `why`, for the moves that got a longer look: see `parseExplanation`.
// - `offer`, how many pawns' worth of material the move offers as a sacrifice.
// - `verdict`, about the move itself: { loss, label }.

import { gameWords, parseExplanation, parseLine } from "./analysis.js";
import { parseState } from "./chess.js";
import { Cancelled } from "./engine.js";
import { finalScore, whiteChances } from "./score.js";

// How many nodes the glances may take together, and each of them at least and
// at most.
const GLANCES = 4_000_000;
const GLANCE_MIN = 20_000;
const GLANCE_MAX = 60_000;
// How many the longer look takes, before the move and after it.
const LOOK = 200_000;
// The moves that give away this much, in percent points, get one.
const SUSPECT = 4;
// The part of the progress that the glances make up.
const GLANCES_SHARE = 0.5;

// From how much given away on a move is what.
const LABELS = [
  [20, "blunder"],
  [10, "mistake"],
  [5, "inaccuracy"],
  [2, "good"],
  [0, "excellent"],
];
// How much worse the second best move has to be for the best one to have been
// the only one.
const ONLY = 15;
// A brilliant move offers a piece because nothing else is as good: it is worth
// this much more than any other move, to a side that is not lost with it and
// was not won without it, in percent. So the famous sacrifices pass, and a
// weak player makes one in every six or seven games.
const BRILLIANCE = 5;
const LOST = 45;
const WON = 85;
// A sacrifice gets a longer look unless it seems to be worse than this.
const DUBIOUS = 10;
// How quickly the accuracy of a move falls with what it gives away.
const ACCURACY_SCALE = 22;

export const isMistake = (node) => ["inaccuracy", "mistake", "blunder"].includes(node.verdict?.label);
export const colorOf = (node) => (node.ply % 2 === 1 ? "w" : "b");

// What the color `me` is not told about the other side while they are playing:
// it would be a hint. Only a brilliant move deserves to be known.
const isSecret = (node, me) => colorOf(node) !== me && node.verdict?.label !== "brilliant";

// Judges a move by what the engine says about the positions before and after.
export function judge(node) {
  const { parent, move, offer } = node;
  const ours = (chances) => (colorOf(node) === "w" ? chances : 100 - chances);
  const [before, after] = [ours(parent.checked.chances), ours(node.checked.chances)];
  const isBest = parent.checked.uci[0] === move;
  const loss = isBest ? 0 : Math.max(0, before - after);
  // What there was without this move, or null if there was no other.
  const { second } = parent.checked;
  const other = !isBest ? before : second === null ? null : ours(second);

  const isSure = parent.checked.isSure && node.checked.isSure;
  const isNeeded = other !== null && other < WON && after - other >= BRILLIANCE;
  if (offer > 0 && isSure && isNeeded && after >= LOST) return { loss, label: "brilliant" };
  if (!isBest) return { loss, label: LABELS.find(([least]) => loss >= least)[1] };
  // Taking back on the same square is hardly ever a choice.
  const isRecapture = parent.move?.slice(2, 4) === move.slice(2, 4);
  const isOnly = other !== null && before - other > ONLY;
  return { loss, label: isOnly && !isRecapture ? "only" : "best" };
}

// How accurately someone has played, in percent, given what their moves gave
// away. The harmonic mean makes a single blunder count.
export function accuracy(losses) {
  if (losses.length === 0) return null;
  const each = losses.map((loss) => 100 * Math.exp(-loss / ACCURACY_SCALE));
  const mean = each.reduce((sum, one) => sum + one, 0) / each.length;
  const harmonic = each.length / each.reduce((sum, one) => sum + 1 / one, 0);
  return (mean + harmonic) / 2;
}

// The review of a whole game, for each color: the accuracy and how many moves
// there were of every label. Null as long as it is not complete.
export function summarize(tree) {
  const { game } = tree;
  if (game.length === 0 || game.some(({ verdict }) => !verdict)) return null;
  const summary = {};
  for (const color of ["w", "b"]) {
    const verdicts = game.filter((node) => colorOf(node) === color).map(({ verdict }) => verdict);
    const counts = {};
    for (const { label } of verdicts) counts[label] = (counts[label] ?? 0) + 1;
    summary[color] = { accuracy: accuracy(verdicts.map(({ loss }) => loss)), counts };
  }
  return summary;
}

// How many moves of a line are worth keeping.
const KEPT_MOVES = 8;

// What a review has found out about the game of `tree`, to be stored with it.
export function packReview(tree) {
  const cut = ({ uci, san, ...rest }) => ({ ...rest, uci: uci.slice(0, KEPT_MOVES), san: san.slice(0, KEPT_MOVES) });
  return [tree.root, ...tree.game].map(({ checked, why, offer }) => ({
    offer,
    checked: checked && cut(checked),
    why: why && { ...why, best: cut(why.best), played: cut(why.played) },
  }));
}

// Puts it back on the nodes of the same game, as far as it goes. If `me` is
// still playing that game, without what is not for them to know.
export function unpackReview(tree, packed, me = null) {
  [tree.root, ...tree.game].forEach((node, i) => {
    node.checked = packed[i]?.checked ?? null;
    node.why = packed[i]?.why ?? null;
    node.offer = packed[i]?.offer ?? null;
  });
  for (const node of tree.game) {
    node.verdict = node.parent.checked && node.checked ? judge(node) : null;
    if (me && isSecret(node, me)) node.verdict = null;
  }
}

export class Reviewer {
  // How far it has come, from 0 to 1, or null when it is not at work.
  progress = null;
  // Why it could not finish, if so.
  failure = null;

  #engine;
  #tell;
  #task = null;

  // `onChange` is called whenever there is something new.
  constructor(engine, onChange) {
    this.#engine = engine;
    this.#tell = onChange;
  }

  // Goes through the game of `tree`, except for what it has seen of it before.
  // The mistakes of the color `first` are explained first. Returns whether it
  // has come to the end.
  async review(tree, first = "w") {
    // The game may go on in the meantime; that is for another time.
    const isDone = await this.#run(tree, tree.game, { first });
    // The engine is not needed any more, and it takes up memory.
    if (isDone) this.#engine.restart();
    return isDone;
  }

  // Judges a move of the game that `me` is still playing, right after it. What
  // is not for them to know gets no verdict, nor does a move that it could not
  // finish with.
  async follow(tree, node, me) {
    if (node.verdict || !tree.has(node)) return;
    const isDone = await this.#run(tree, [node], { first: me, isHurried: colorOf(node) !== me });
    if (!isDone || isSecret(node, me)) node.verdict = null;
    // The game goes on without it all the same.
    this.failure = null;
  }

  stop() {
    if (!this.#task) return;
    this.#task = null;
    this.progress = null;
    this.#engine.restart();
  }

  // Judges `moves`. In a hurry it does not explain mistakes.
  async #run(tree, moves, { first, isHurried = false }) {
    this.stop();
    const task = {};
    this.#task = task;
    this.failure = null;
    this.#advance(0);
    const ask = async (command) => {
      const answer = await this.#engine.ask(command);
      if (task !== this.#task) throw new Cancelled("the review was stopped");
      if (answer.startsWith("error ")) throw new Error(answer.slice(6));
      return answer;
    };
    try {
      await this.#glance(tree, moves, ask);
      await this.#lookAgain(tree, moves, { first, isHurried }, ask);
    } catch (error) {
      if (task !== this.#task) return false;
      this.failure = error;
    }
    this.#task = null;
    this.progress = null;
    this.#tell();
    return this.failure === null;
  }

  async #glance(tree, moves, ask) {
    const positions = [...new Set(moves.flatMap((node) => [node.parent, node]))];
    const nodes = Math.round(Math.min(GLANCE_MAX, Math.max(GLANCE_MIN, GLANCES / positions.length)));
    const rest = positions.filter(({ checked }) => !checked).reverse();
    for (const [i, node] of rest.entries()) {
      const isLast = node === positions.at(-1);
      node.checked = (isLast && (await this.#ending(tree, node, ask))) || (await this.#look(tree, node, nodes, ask));
      this.#advance((GLANCES_SHARE * (i + 1)) / rest.length);
    }
    for (const node of moves) node.offer ??= Number(await ask(`sacrifice ${words(tree, node)}`));
  }

  // What to know about the last position if the game is over by the rules,
  // otherwise null.
  async #ending(tree, node, ask) {
    const position = parseState(await ask(`state ${words(tree, node)}`));
    if (position.status === "ongoing") return null;
    return { chances: finalScore(position).chances, score: null, depth: 0, uci: [], san: [], second: null, isSure: true };
  }

  async #look(tree, node, nodes, ask) {
    const answer = await ask(`analyse 2 ${nodes} 0 ${words(tree, node)}`);
    const [best, second] = answer.split("\n").map(parseLine);
    return found(best, second ? whiteChances(second.score) : null, nodes >= LOOK);
  }

  // Looks again wherever a glance was not enough. That may change what the
  // moves next to it seem to be, so it goes on until nothing is left.
  async #lookAgain(tree, moves, { first, isHurried }, ask) {
    for (let done = 0; ; done++) {
      for (const node of moves) node.verdict = judge(node);
      const doubts = moves.flatMap(doubtsAbout);
      const isSuspect = ({ why, verdict }) => !isHurried && !why && verdict.loss >= SUSPECT;
      const suspects = moves.filter(isSuspect);
      const rest = doubts.length + suspects.length;
      this.#advance(GLANCES_SHARE + ((1 - GLANCES_SHARE) * (done + 1)) / (done + 1 + rest));
      if (rest === 0) return;
      if (doubts.length > 0) {
        const [node] = doubts;
        node.checked = await this.#look(tree, node, LOOK, ask);
        continue;
      }
      const node = suspects.find((suspect) => colorOf(suspect) === first) ?? suspects[0];
      const { parent, move } = node;
      node.why = parseExplanation(await ask(`explain ${LOOK} ${move} ${words(tree, parent)}`));
      const { best, played } = node.why;
      parent.checked = refined(parent.checked, best);
      if (node.checked.score) {
        node.checked = refined(node.checked, { ...played, uci: played.uci.slice(1), san: played.san.slice(1) });
      }
    }
  }

  #advance(progress) {
    this.progress = Math.max(this.progress ?? 0, progress);
    this.#tell();
  }
}

// The positions before and after a move that need more than a glance: they
// contradict each other, since the engine's own choice cannot change much, or
// the move between them may be a brilliant sacrifice.
function doubtsAbout(node) {
  const { parent, move, checked, offer, verdict } = node;
  const isOwnChoice = parent.checked.uci[0] === move;
  const isContradiction = isOwnChoice && Math.abs(parent.checked.chances - checked.chances) >= SUSPECT;
  const isPromising = offer > 0 && verdict.loss <= DUBIOUS;
  if (!isContradiction && !isPromising) return [];
  return [node, parent].filter((position) => !position.checked.isSure);
}

const words = (tree, node) => gameWords({ fen: tree.fen, moves: tree.path(node) });

const found = ({ score, depth, uci, san }, second, isSure) => ({
  chances: whiteChances(score),
  score,
  depth,
  uci,
  san,
  second,
  isSure,
});

// The same after a longer look, which does not say what the second best move
// is: the first look's still holds if the best one is the same.
const refined = (glance, line) => found(line, glance.uci[0] === line.uci[0] ? glance.second : null, true);
