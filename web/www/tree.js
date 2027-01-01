// The moves of a game and the alternatives tried along the way.
//
// Every move is a node { move, san, ply, parent, children, played }. The root
// stands for the starting position. `ply` counts the moves of both sides, so
// that white's are odd. `played` marks the moves of the game itself; its next
// move is always the first child. `position` and `found` are what the engine
// says about the position after the move (see study.js); `checked`, `verdict`,
// `why` and `offer` come from a review of the game (see review.js). All are
// null until they are known.

import { plyOf } from "./chess.js";

const node = (parent, ply, move = null, san = null) => ({
  move,
  san,
  ply,
  parent,
  children: [],
  played: parent === null,
  position: null,
  found: null,
  checked: null,
  verdict: null,
  why: null,
  offer: null,
});

export class MoveTree {
  // The FEN that the game starts from, or null for the usual position.
  fen;
  root;

  constructor(fen = null) {
    this.fen = fen;
    this.root = node(null, fen ? plyOf(fen) : 0);
  }

  // The nodes of the game's own moves, in order.
  get game() {
    const nodes = [];
    for (let next = this.root.children[0]; next?.played; next = next.children[0]) nodes.push(next);
    return nodes;
  }

  // The last move of the game, or the root if there is none.
  get end() {
    return this.game.at(-1) ?? this.root;
  }

  // Makes the game's moves those of `moves`; `san` names them, as far as that
  // is known. Moves that have been taken back are removed, with what was tried
  // after them.
  follow(moves, san = []) {
    const old = this.game;
    const isKept = (at, i) => at.move === moves[i];
    const kept = old.findIndex((at, i) => !isKept(at, i));
    if (kept >= 0) this.remove(old[kept]);
    let last = this.root;
    moves.forEach((move, i) => {
      // What was tried here before may turn out to be what was played.
      const child = this.add(last, move, san[i]);
      child.played = true;
      last.children = [child, ...last.children.filter((other) => other !== child)];
      last = child;
    });
  }

  // The node after `move` from `parent`, a new one if it has not been tried.
  add(parent, move, san = null) {
    let child = parent.children.find((other) => other.move === move);
    if (!child) {
      child = node(parent, parent.ply + 1, move);
      parent.children.push(child);
    }
    child.san ??= san;
    return child;
  }

  // The moves from the start to a node.
  path(end) {
    const moves = [];
    for (let at = end; at.parent; at = at.parent) moves.push(at.move);
    return moves.reverse();
  }

  // The last node of the line that goes on from a node.
  lineEnd(at) {
    while (at.children.length > 0) [at] = at.children;
    return at;
  }

  has(at) {
    while (at.parent?.children.includes(at)) at = at.parent;
    return at === this.root;
  }

  // Where the alternative that a node belongs to begins, or null if it is a
  // move of the game.
  branch(at) {
    if (at.played) return null;
    while (!at.parent.played && at.parent.children[0] === at) at = at.parent;
    return at;
  }

  // Removes a node with everything after it, and returns the one before.
  remove(at) {
    at.parent.children = at.parent.children.filter((other) => other !== at);
    return at.parent;
  }
}
