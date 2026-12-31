// Adding games from elsewhere: a dialog that takes the text of a PGN file, or a
// single position as a FEN, and asks which of the players it was.

import { element } from "./dom.js";
import { dateOf, readGames } from "./pgn.js";

const FEN = /^\s*(?:[pnbrqkPNBRQK1-8]+\/){7}[pnbrqkPNBRQK1-8]+\s+[wb](?:\s|$)/;
// How many names there are to choose from at most.
const NAMES = 4;

// A number for a text that is the same every time (FNV-1a), so that a game
// that is added twice is there once.
function fingerprint(text) {
  let hash = 0xcbf29ce484222325n;
  for (const byte of new TextEncoder().encode(text)) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  return hash.toString(36);
}

const nameIn = ({ tags }, color) => {
  const name = tags.get(color === "w" ? "White" : "Black") ?? "";
  return /^[?\s]*$/.test(name) ? "" : name;
};

// The names in some games (see `readGames`), the most frequent first.
export function namesIn(games) {
  const counts = new Map();
  for (const game of games) {
    for (const name of [nameIn(game, "w"), nameIn(game, "b")].filter(Boolean)) counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  return [...counts].sort(([, a], [, b]) => b - a).map(([name]) => name);
}

// Who of them the player probably is: someone known from earlier, or whoever
// is in all of several games. Null if nobody can tell.
export function guessPlayer(games, known) {
  const names = namesIn(games);
  const familiar = names.find((name) => known.includes(name));
  if (familiar) return familiar;
  const isEverywhere = (name) => games.every((game) => nameIn(game, "w") === name || nameIn(game, "b") === name);
  const everywhere = names.filter(isEverywhere);
  return games.length > 1 && everywhere.length === 1 ? everywhere[0] : null;
}

// A game of the library (see library.js) made of one of a PGN file. `player`
// is the name of the player in it, or null.
export function toGame(game, player) {
  const { tags, result, fen, moves, san } = game;
  const [white, black] = [nameIn(game, "w"), nameIn(game, "b")];
  const date = dateOf(tags);
  const rating = (name) => (/^\d+$/.test(tags.get(name) ?? "") ? tags.get(name) : null);
  return {
    id: `pgn-${fingerprint([white, black, date, fen, ...moves].join("|"))}`,
    source: "pgn",
    date,
    white,
    black,
    ratings: { w: rating("WhiteElo"), b: rating("BlackElo") },
    me: player === null ? null : player === white ? "w" : player === black ? "b" : null,
    level: null,
    result,
    fen,
    moves,
    san,
  };
}

export class Importer {
  #dialog;
  #form;
  #text;
  #note;
  #who;
  #rules;
  #names;
  #games = [];
  #fen = null;
  // Counts the readings; only the last one matters.
  #begun = 0;

  // `rules` is an engine that reads the text, `names` returns the names that
  // the player has had so far. `onGames` is called with the games to add and the
  // player's name in them, or null, `onPosition` with a FEN.
  constructor(dialog, { rules, names, onGames, onPosition }) {
    this.#dialog = dialog;
    this.#form = dialog.querySelector("form");
    [this.#text, this.#note, this.#who] = ["textarea", ".import-note", ".import-who"].map((part) => dialog.querySelector(part));
    this.#rules = rules;
    this.#names = names;
    this.#text.addEventListener("input", () => this.#read());
    dialog.querySelector("input[type=file]").addEventListener("change", async ({ target }) => {
      const [file] = target.files;
      if (!file) return;
      this.#text.value = await file.text();
      target.value = "";
      this.#read();
    });
    this.#who.addEventListener("change", () => this.#allow());
    this.#form.addEventListener("submit", (event) => {
      if (event.submitter?.value !== "add") return;
      if (this.#fen) onPosition(this.#fen);
      else if (this.#games.length > 0) onGames(this.#games.map((game) => toGame(game, this.#player)), this.#player);
    });
  }

  open() {
    this.#text.value = "";
    this.#read();
    this.#dialog.showModal();
  }

  get #player() {
    return this.#form.elements.who?.value || null;
  }

  async #read() {
    const begun = ++this.#begun;
    const text = this.#text.value;
    this.#games = [];
    this.#fen = null;
    let note = "";
    try {
      if (FEN.test(text)) {
        const fen = text.trim().replace(/\s+/g, " ");
        const answer = await this.#rules.ask(`state fen ${fen}`);
        if (begun !== this.#begun) return;
        if (answer.startsWith("error ")) note = "Bu konum geçerli bir satranç konumu değil.";
        else {
          this.#fen = fen;
          note = "Bir konum: Analiz'de açılacak.";
        }
      } else if (text.trim()) {
        const games = readGames(await this.#rules.ask(`pgn ${text}`));
        if (begun !== this.#begun) return;
        this.#games = games.filter(({ moves }) => moves.length > 0);
        const broken = games.filter(({ problem }) => problem).length;
        note = this.#games.length > 0 ? `${this.#games.length} oyun bulundu.` : "Bu metinde oyun bulamadım.";
        if (broken > 0) note += ` ${broken} oyun yalnız bir yere kadar okunabildi.`;
      }
    } catch (error) {
      if (begun !== this.#begun) return;
      console.error(error);
      note = "Motor okuyamadı; yeniden dene.";
    }
    this.#note.textContent = note;
    this.#askWho();
    this.#allow();
  }

  // Games can be added once it is known who the player was: only their own
  // mistakes are worth working on.
  #allow() {
    const isKnown = this.#who.hidden || this.#form.querySelector("[name=who]:checked") !== null;
    this.#form.querySelector("[value=add]").disabled = !this.#fen && (this.#games.length === 0 || !isKnown);
  }

  // Lets the player choose their name.
  #askWho() {
    const names = namesIn(this.#games);
    this.#who.hidden = names.length === 0;
    if (names.length === 0) {
      this.#who.querySelector(".names").replaceChildren();
      return;
    }
    const guess = guessPlayer(this.#games, this.#names());
    const shown = [...new Set([guess, ...names].filter(Boolean))].slice(0, NAMES);
    const options = [...shown, ""].map((name) => {
      const label = element("label", "");
      const input = document.createElement("input");
      Object.assign(input, { type: "radio", name: "who", value: name, checked: name === guess });
      label.append(input, element("span", "", name || "Hiçbiri"));
      return label;
    });
    this.#who.querySelector(".names").replaceChildren(...options);
  }
}
