// The games that have been played here or added from elsewhere, with their
// reviews, and the exercises made of the player's mistakes in them. All of it
// stays in the browser (see stores.js).
//
// A game is { id, source, date, added, white, black, me, level, result, fen,
// moves, san, review, accuracy }: `source` is "fishrod" for games against the
// engine, which have a `level`, and "pgn" for others, which have names; `me` is
// the player's color or null; `review` see `packReview`; `accuracy` is that of
// both colors.
//
// An exercise is { id, game, ply, fen, moves, color, played, chances, why,
// kind, stage, due }: the position after `moves` from `fen`, in which `color`
// has `played` a mistake; how good its chances were before, and why it was one
// (see review.js). `stage` counts how often it has been solved in a row, and
// `due` is the day to ask again, or null once it has been learned.

import { colorOf, isMistake, packReview, summarize } from "./review.js";

// After so many days an exercise that has been solved is asked again.
const INTERVALS = [1, 3, 7, 21];
// How many games the statistics look back.
const RECENT_GAMES = 30;

const DAY = 24 * 60 * 60 * 1000;
export function addDays(date, days) {
  return new Date(Date.parse(date) + days * DAY).toISOString().slice(0, 10);
}

// What kind of mistake a move was, for the statistics.
export function kindOf({ reason, tactic, cause }) {
  switch (reason) {
    case "mated":
      return "mate-allowed";
    case "misses-mate":
      return "mate-missed";
    case "ends":
      return "draw";
    case "misses":
      return tactic.name === "capture" ? "capture-missed" : "tactic-missed";
    case "loses":
      if (tactic.name === "capture") return cause ?? "tactic";
      return tactic.name === "fork" ? "fork" : "tactic";
    default:
      return "position";
  }
}

// When an exercise is to be asked again, after it has been solved at once or
// not.
export function schedule(exercise, isSolved, today) {
  const stage = isSolved ? exercise.stage + 1 : 0;
  const days = isSolved ? INTERVALS[stage - 1] : 1;
  return { ...exercise, stage, due: stage > INTERVALS.length || days === undefined ? null : addDays(today, days) };
}

export class Library {
  // By their ids.
  games = new Map();
  exercises = new Map();
  // Counts how often the games have changed.
  changes = 0;
  #stores = null;
  // Games that came before the stores were open.
  #early = [];

  // Reads everything from the stores (see stores.js).
  async load(stores) {
    const [games, exercises] = await Promise.all([stores.games.all(), stores.exercises.all()]);
    this.#stores = stores;
    this.games = new Map(games.map((game) => [game.id, game]));
    this.exercises = new Map(exercises.map((one) => [one.id, one]));
    this.changes++;
    for (const game of this.#early.splice(0)) await this.keep(game);
  }

  // The games, the latest first.
  get list() {
    const day = ({ date }) => date ?? "";
    return [...this.games.values()].sort((a, b) => day(b).localeCompare(day(a)) || b.added - a.added);
  }

  // Keeps a game; what is known about it already stays unless there is
  // something new.
  async keep(game) {
    if (!this.#stores) this.#early.push(game);
    const known = this.games.get(game.id);
    const kept = { review: null, accuracy: null, added: Date.now(), ...known, ...game };
    // Other moves: the old review is of another game.
    if (known?.review && !game.review && known.moves.join() !== kept.moves.join()) {
      Object.assign(kept, { review: null, accuracy: null });
    }
    this.games.set(kept.id, kept);
    this.changes++;
    await this.#stores?.games.put(kept);
    return kept;
  }

  // Keeps a game with the review of its `tree`, and makes exercises of the
  // player's mistakes. Returns how many new ones there are.
  async keepReview(game, tree, today) {
    const summary = summarize(tree);
    const accuracy = { w: summary.w.accuracy, b: summary.b.accuracy };
    const review = packReview(tree);
    await this.keep({ ...game, review, accuracy });
    const mistakes = tree.game.filter((node) => colorOf(node) === game.me && isMistake(node) && node.why);
    // Small ones are not worth the time.
    const worth = mistakes.filter(({ verdict }) => verdict.label !== "inaccuracy");
    const made = new Set(worth.map(({ ply }) => `${game.id}/${ply}`));
    for (const { id, game: from } of [...this.exercises.values()]) {
      if (from === game.id && !made.has(id)) await this.#drop(id);
    }
    let added = 0;
    for (const node of worth) {
      const id = `${game.id}/${node.ply}`;
      if (this.exercises.has(id)) continue;
      added++;
      const { chances } = node.parent.checked;
      await this.update({
        id,
        game: game.id,
        ply: node.ply,
        fen: tree.fen,
        moves: tree.path(node.parent),
        color: game.me,
        played: { uci: node.move, san: node.san },
        chances: game.me === "w" ? chances : 100 - chances,
        why: review[tree.game.indexOf(node) + 1].why,
        kind: kindOf(node.why),
        stage: 0,
        due: today,
      });
    }
    return added;
  }

  // Forgets a game and the exercises made of it.
  async remove(id) {
    this.games.delete(id);
    this.changes++;
    await this.#stores?.games.delete(id);
    for (const exercise of [...this.exercises.values()]) {
      if (exercise.game === id) await this.#drop(exercise.id);
    }
  }

  // Keeps an exercise as it is now.
  async update(exercise) {
    this.exercises.set(exercise.id, exercise);
    await this.#stores?.exercises.put(exercise);
  }

  // The exercises to be asked today, the worst mistakes of the latest games
  // first.
  due(today) {
    const added = ({ game }) => this.games.get(game)?.added ?? 0;
    return [...this.exercises.values()]
      .filter(({ due }) => due !== null && due <= today)
      .sort((a, b) => a.due.localeCompare(b.due) || added(b) - added(a) || a.ply - b.ply);
  }

  // Which kinds of mistakes the player made in the latest reviewed games, the
  // most frequent first: { games, kinds: [[kind, count]] }.
  statistics() {
    const games = this.list.filter(({ me, review }) => me && review).slice(0, RECENT_GAMES);
    const ids = new Set(games.map(({ id }) => id));
    const counts = new Map();
    for (const { game, kind } of this.exercises.values()) {
      if (ids.has(game)) counts.set(kind, (counts.get(kind) ?? 0) + 1);
    }
    return { games: games.length, kinds: [...counts].sort(([, a], [, b]) => b - a) };
  }

  async #drop(id) {
    this.exercises.delete(id);
    await this.#stores?.exercises.delete(id);
  }
}
