// Draws the moves of a game in two columns, and the alternatives below the
// moves that they replace.

import { inTurkish, moveNumber } from "./chess.js";
import { element } from "./dom.js";
import { SIGNS, signOf } from "./report.js";

// All that the list depends on, except for which move is the current one.
function contentOf(tree, { isOpen, hint, labelOf }) {
  const parts = [isOpen, hint];
  const rest = [tree.root];
  while (rest.length > 0) {
    const node = rest.pop();
    parts.push(node, node.san, node.played, labelOf(node));
    rest.push(...node.children);
  }
  return parts;
}

export class MoveList {
  #el;
  #content = [];
  // The elements of the moves by their nodes in the tree, and the other way
  // round.
  #elements = new Map();
  #nodes = new Map();
  #current = null;
  #labelOf = () => null;

  // `onPick` is called with the node of a move that is tapped.
  constructor(el, onPick) {
    this.#el = el;
    el.addEventListener("click", (event) => {
      const node = this.#nodes.get(event.target.closest("button"));
      if (node) onPick(node);
    });
    // When the window changes or a phone is turned.
    new ResizeObserver(() => this.#reveal()).observe(el);
  }

  // Shows the moves of a tree, the one of the node `at` as the current one.
  // With `isOpen` the moves can be tapped and alternatives are shown, otherwise
  // it is only the game. `hint` is what to write when there are no moves, and
  // `labelOf` tells what a review has made of a move, or null. While the
  // current move has no name yet the list stays as it is.
  show(tree, at, { isOpen, hint, labelOf }) {
    if (at.parent && !at.san) return;
    this.#labelOf = labelOf;
    // Leafing through a long game does not have to build the list each time.
    const content = contentOf(tree, { isOpen, hint, labelOf });
    if (content.length !== this.#content.length || content.some((part, i) => part !== this.#content[i])) {
      this.#content = content;
      this.#build(tree, isOpen, hint);
    }
    this.#current?.classList.remove("current");
    this.#current?.removeAttribute("aria-current");
    this.#current = this.#elements.get(at) ?? null;
    this.#current?.classList.add("current");
    this.#current?.setAttribute("aria-current", "true");
    this.#reveal();
  }

  #build(tree, isOpen, hint) {
    this.#elements.clear();
    this.#nodes.clear();
    const rows = [];
    let row = null;
    let [move, ...others] = tree.root.children;
    while (move?.san && (move.played || isOpen)) {
      if (!row || move.ply % 2 === 1) {
        row = element("div", "row");
        row.append(element("span", "number", `${Math.ceil(move.ply / 2)}.`));
        if (move.ply % 2 === 0) row.append(element("span", "move skipped", "…"));
        rows.push(row);
      }
      row.append(this.#move(move, isOpen));
      const named = others.filter(({ san }) => san);
      if (isOpen && named.length > 0) {
        rows.push(...named.map((other) => this.#alternative(other)));
        row = null;
      }
      [move, ...others] = move.children;
    }
    if (rows.length === 0) rows.push(element("p", "moves-empty", hint));
    this.#el.replaceChildren(...rows);
  }

  #move(node, isOpen) {
    const el = element(isOpen ? "button" : "span", node.played ? "move" : "move tried", inTurkish(node.san));
    if (isOpen) el.type = "button";
    // Good moves need no sign: the list would be full of them.
    const label = this.#labelOf(node);
    if (SIGNS[label] && label !== "best") el.append(signOf(label));
    this.#elements.set(node, el);
    this.#nodes.set(el, node);
    return el;
  }

  #alternative(first) {
    const el = element("div", "alternative");
    el.append(...this.#text(first));
    return el;
  }

  // The moves from a node on as running text, with what was tried instead of
  // them in brackets.
  #text(first) {
    const elements = [];
    const write = (node, begins) => {
      const number = moveNumber(node.ply, begins);
      if (number) elements.push(element("span", "number", number));
      elements.push(this.#move(node, true));
    };
    write(first, true);
    let [next, ...others] = first.children;
    while (next?.san) {
      write(next, elements.at(-1).className === "bracket");
      for (const other of others.filter(({ san }) => san)) {
        elements.push(element("span", "bracket", "("), ...this.#text(other), element("span", "bracket", ")"));
      }
      [next, ...others] = next.children;
    }
    return elements;
  }

  // Scrolls the list, and only the list, until the current move can be seen.
  #reveal() {
    if (!this.#current) {
      this.#el.scrollTop = 0;
      return;
    }
    const list = this.#el.getBoundingClientRect();
    const { top, bottom } = this.#current.getBoundingClientRect();
    if (top < list.top) this.#el.scrollTop += top - list.top - 4;
    if (bottom > list.bottom) this.#el.scrollTop += bottom - list.bottom + 4;
  }
}
