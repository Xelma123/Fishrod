// Draws what the engine thinks of a position: the bar beside the board and the
// best lines.

import { inTurkish, moveNumber } from "./chess.js";
import { element } from "./dom.js";
import { scoreText, verdict, whiteChances } from "./score.js";

// How many moves of a line are shown at most.
const LINE_MOVES = 14;
// Only a mate fills the bar; short of that this much is left, in percent.
const REST = 3;
// How long the lines hold still after a tap on them, in milliseconds.
const HOLD_MS = 100;

// The bar for a score (see score.js).
export function barOf(score) {
  const isMate = score.mate !== undefined;
  const chances = whiteChances(score);
  const share = isMate ? chances : Math.min(100 - REST, Math.max(REST, chances));
  const digits = !isMate && Math.abs(score.cp) < 995 ? 1 : 0;
  const text = scoreText(score, digits).replace(/^[+−]/, "");
  return { chances: share, text, words: `${verdict(score)}, ${scoreText(score)}` };
}

// Draws the bar: { chances, text, words }, white's share in percent, what to
// write at the end of the side that is ahead, and what to read out.
export function drawBar(el, { chances, text, words }, orientation) {
  const [white, black] = el.children;
  el.style.setProperty("--white", `${chances}%`);
  el.classList.toggle("flipped", orientation === "b");
  white.textContent = chances >= 50 ? text : "";
  black.textContent = chances < 50 ? text : "";
  el.setAttribute("aria-label", `Değerlendirme: ${words}`);
}

// The engine's best lines, `count` rows one below the other. `onPick` is
// called when a move is tapped: with the node that the line begins from (see
// tree.js), the line, and the number of its moves that lead there.
export class LineList {
  #rows;
  #shown;
  #from = null;
  // The lines change all the time, but not under a finger.
  #isHeld = false;
  #waiting = null;

  constructor(el, count, onPick) {
    this.#rows = Array.from({ length: count }, () => element("li", "line"));
    this.#shown = new Array(count).fill(null);
    el.append(...this.#rows);
    el.addEventListener("pointerdown", () => (this.#isHeld = true));
    for (const type of ["pointerup", "pointercancel"]) {
      window.addEventListener(type, () => this.#isHeld && setTimeout(() => this.#release(), HOLD_MS));
    }
    el.addEventListener("click", (event) => {
      const button = event.target.closest("button");
      if (!button) return;
      const line = this.#shown[this.#rows.indexOf(button.closest("li"))];
      onPick(this.#from, line, Number(button.dataset.count));
    });
  }

  // Shows the lines (see `parseLine`) from a node.
  show(lines, from) {
    if (this.#isHeld) {
      this.#waiting = [lines, from];
      return;
    }
    this.#from = from;
    this.#rows.forEach((row, i) => {
      const line = lines[i] ?? null;
      if (line === this.#shown[i]) return;
      this.#shown[i] = line;
      row.replaceChildren(...(line ? this.#lineElements(line, from.ply + 1) : []));
    });
  }

  #release() {
    this.#isHeld = false;
    if (this.#waiting) this.show(...this.#waiting);
    this.#waiting = null;
  }

  #lineElements({ score, san }, ply) {
    const moves = element("span", "line-moves");
    san.slice(0, LINE_MOVES).forEach((name, i) => {
      const number = moveNumber(ply + i, i === 0);
      if (number) moves.append(element("span", "number", number));
      const button = element("button", "move", inTurkish(name));
      button.type = "button";
      button.dataset.count = i + 1;
      moves.append(button);
    });
    const leader = whiteChances(score) >= 50 ? "white" : "black";
    return [element("span", `score ${leader}`, scoreText(score)), moves];
  }
}
