// Draws how the winning chances went through a game: white's share from below,
// black's from above, with a dot for every mistake that mattered. A tap goes to
// that move, and moving along the graph leafs through the game.

import { inTurkish, moveNumber } from "./chess.js";
import { element } from "./dom.js";
import { scoreText } from "./score.js";
import { LABEL_NAMES } from "./words.js";

const NS = "http://www.w3.org/2000/svg";
const DOTS = ["brilliant", "mistake", "blunder"];

export class Graph {
  #el;
  #area = document.createElementNS(NS, "path");
  #dots = element("div", "graph-dots");
  #cursor = element("div", "graph-cursor");
  #tip = element("div", "graph-tip");
  // The positions of the game, from its start on.
  #nodes = [];

  // `onPick` is called with the node of the position picked.
  constructor(el, onPick) {
    this.#el = el;
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", "0 0 100 100");
    svg.setAttribute("preserveAspectRatio", "none");
    svg.append(this.#area);
    this.#tip.hidden = true;
    el.append(svg, this.#dots, this.#cursor, this.#tip);

    const nodeAt = ({ clientX }) => {
      const { left, width } = el.getBoundingClientRect();
      const share = Math.min(1, Math.max(0, (clientX - left) / width));
      return this.#nodes[Math.round(share * (this.#nodes.length - 1))];
    };
    el.addEventListener("pointerdown", (event) => {
      if (event.button > 0 || this.#nodes.length === 0) return;
      el.setPointerCapture(event.pointerId);
      onPick(nodeAt(event));
    });
    el.addEventListener("pointermove", (event) => {
      if (this.#nodes.length === 0) return;
      const node = nodeAt(event);
      if (event.buttons > 0) onPick(node);
      this.#point(event.pointerType === "mouse" ? node : null);
    });
    for (const type of ["pointerleave", "pointercancel"]) el.addEventListener(type, () => this.#point(null));
  }

  // Shows the game of `tree` as far as it has been reviewed, and where in it
  // the position `at` is.
  show(tree, at) {
    this.#nodes = [tree.root, ...tree.game];
    const known = this.#nodes.map(({ checked }, i) => (checked ? [this.#x(i), 100 - checked.chances] : null)).filter(Boolean);
    const [first, last] = [known[0], known.at(-1)];
    const points = known.map(([x, y]) => `${x.toFixed(2)},${y.toFixed(2)}`);
    this.#area.setAttribute("d", first ? `M${first[0]},100 L${points.join(" L")} L${last[0]},100 Z` : "");

    const dots = this.#nodes.flatMap(({ verdict, checked }, i) => {
      if (!DOTS.includes(verdict?.label)) return [];
      const dot = element("span", `graph-dot ${verdict.label}`);
      dot.style.left = `${this.#x(i)}%`;
      dot.style.top = `${100 - checked.chances}%`;
      return dot;
    });
    this.#dots.replaceChildren(...dots);
    while (at.parent && !at.played) at = at.parent;
    this.#cursor.style.left = `${this.#x(this.#nodes.indexOf(at))}%`;
  }

  #x(index) {
    return (100 * index) / Math.max(1, this.#nodes.length - 1);
  }

  // Says what is under the pointer.
  #point(node) {
    this.#tip.hidden = !node?.checked;
    if (this.#tip.hidden) return;
    const { score } = node.checked;
    const parts = [score ? scoreText(score) : "son"];
    if (node.parent) parts.push(`${moveNumber(node.ply, true)} ${inTurkish(node.san)}`);
    if (node.verdict) parts.push(LABEL_NAMES[node.verdict.label]);
    this.#tip.textContent = parts.join(" · ");
    const share = this.#x(this.#nodes.indexOf(node));
    this.#tip.style.left = `${share}%`;
    this.#tip.style.transform = `translateX(${-share}%)`;
  }
}
