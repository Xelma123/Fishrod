// The board on the page: draws a position and turns taps, drags and keys into
// moves. It knows no rules; it is told which moves are legal, and passes a
// move on instead of playing it.
//
// On top of the pieces the right mouse button draws arrows, from the square
// where it is pressed to the one where it is let go, or a circle when both are
// the same. Shift draws in red, Alt or Ctrl in blue; drawing a mark again
// removes it. A new position or a left click clears them all. The page can
// draw an arrow of its own below those (`point`), and signs on squares
// (`badge`).

import { FILES, fromSquare, squareName, toSquare } from "./chess.js";

export const COLOR_NAMES = { w: "beyaz", b: "siyah" };
const PIECE_NAMES = { K: "şah", Q: "vezir", R: "kale", B: "fil", N: "at", P: "piyon" };

// How far a pressed pointer moves before a tap becomes a drag, in pixels.
const DRAG_DISTANCE = 5;

const KEYS = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };

function svgElement(tag, attributes) {
  const el = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  return el;
}

function pieceImage(piece, className) {
  const img = document.createElement("img");
  img.className = className;
  img.alt = "";
  img.draggable = false;
  img.src = `pieces/${piece}.svg`;
  return img;
}

function markColor(event) {
  if (event.shiftKey) return "red";
  if (event.altKey || event.ctrlKey || event.metaKey) return "blue";
  return "green";
}

export class Board {
  #el;
  #marksEl;
  #chooser;
  #onMove;
  #squares = new Array(64);

  // What is shown; see `show`.
  #shown = { fen: "", pieces: new Array(64).fill(null), legal: [], movable: null, last: null, checked: null };
  #orientation = null;
  #selected = null;
  // The square that the keyboard acts on.
  #cursor = null;
  // Arrows and circles: { from, to, color }; and the one being drawn.
  #marks = [];
  #marking = null;
  // The arrow that `point` draws, { move, color }, or null, and the signs that
  // `badge` has put on squares.
  #pointed = null;
  #badges = [];
  #arrowsEl = svgElement("g", {});
  #badgesEl = svgElement("g", {});
  #drag = null;

  // `board`, `marks` and `chooser` are the elements for the squares, for the
  // arrows over them and for the choice of a promotion. `onMove` is called with
  // each move made, and whether it should be animated.
  constructor({ board, marks, chooser }, onMove) {
    this.#el = board;
    this.#marksEl = marks;
    marks.append(this.#arrowsEl, this.#badgesEl);
    this.#chooser = chooser;
    this.#onMove = onMove;
    board.addEventListener("pointerdown", (event) => this.#pointerDown(event));
    board.addEventListener("pointermove", (event) => this.#pointerMove(event));
    board.addEventListener("pointerup", (event) => this.#pointerEnd(event, true));
    board.addEventListener("pointercancel", (event) => this.#pointerEnd(event, false));
    board.addEventListener("contextmenu", (event) => event.preventDefault());
    // The focus is for the keyboard only, so that its arrows do not walk over
    // the squares after a click.
    board.addEventListener("mousedown", (event) => event.preventDefault());
    board.addEventListener("keydown", (event) => this.#keyDown(event));
    board.addEventListener("focusin", (event) => {
      const sq = this.#squares.indexOf(event.target);
      if (sq >= 0) this.#moveCursor(sq);
    });
    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape") this.#putDown();
    });
  }

  // Draws a position: `fen` tells positions apart, `pieces` are its pieces by
  // square and `legal` its legal moves. `movable` is the color whose pieces may
  // be moved, or null; `last` the move that led here, `checked` the square of a
  // king in check, `orientation` the color at the bottom. `moved` is a move to
  // animate, if it has just been played.
  show({ fen, pieces, legal, movable, last, checked, orientation, moved = null }) {
    const isNew = fen !== this.#shown.fen || movable !== this.#shown.movable;
    this.#shown = { fen, pieces, legal, movable, last, checked };
    if (orientation !== this.#orientation) {
      this.#orientation = orientation;
      this.#build();
      this.badge([]);
    }
    if (isNew) {
      this.#marks = [];
      this.#pointed = null;
      this.#cancelDrag();
      this.#putDown();
    }
    this.#draw();
    this.#drawMarks();
    if (moved) this.#slide(fromSquare(moved), toSquare(moved));
  }

  // Points out a move with an arrow, until the position changes; null removes
  // it. The color is a class of the style sheet.
  point(move, color = "engine") {
    if (move === (this.#pointed?.move ?? null) && (!move || color === this.#pointed.color)) return;
    this.#pointed = move && { move, color };
    this.#drawMarks();
  }

  // Puts signs on the corners of squares: { square, sign, name }, `name` being a
  // class of the style sheet. They replace the last ones; those that were not
  // there before pop up.
  badge(badges) {
    const key = ({ square, name }) => `${square} ${name}`;
    const known = new Set(this.#badges.map(key));
    if (badges.length === known.size && badges.every((badge) => known.has(key(badge)))) return;
    this.#badges = badges;
    this.#badgesEl.replaceChildren(...badges.map((badge) => this.#badgeElement(badge, !known.has(key(badge)))));
  }

  // Squares

  #build() {
    const rows = [];
    const whiteBelow = this.#orientation === "w";
    for (let row = 0; row < 8; row++) {
      const rowEl = document.createElement("div");
      rowEl.className = "row";
      rowEl.setAttribute("role", "row");
      for (let col = 0; col < 8; col++) {
        const file = whiteBelow ? col : 7 - col;
        const rank = whiteBelow ? 7 - row : row;
        const el = document.createElement("div");
        el.className = (file + rank) % 2 === 0 ? "square dark" : "square";
        el.setAttribute("role", "gridcell");
        el.tabIndex = -1;
        if (col === 0) el.append(this.#coordinate("coord-rank", rank + 1));
        if (row === 7) el.append(this.#coordinate("coord-file", FILES[file]));
        this.#squares[rank * 8 + file] = el;
        rowEl.append(el);
      }
      rows.push(rowEl);
    }
    this.#el.replaceChildren(...rows);
    this.#moveCursor(this.#cursor ?? (whiteBelow ? 12 : 52));
  }

  #coordinate(className, text) {
    const span = document.createElement("span");
    span.className = `coord ${className}`;
    span.textContent = text;
    span.setAttribute("aria-hidden", "true");
    return span;
  }

  #draw() {
    const { pieces, last, checked } = this.#shown;
    const lastSquares = last ? [fromSquare(last), toSquare(last)] : [];
    const targets = new Set(this.#selected === null ? [] : this.#movesFrom(this.#selected).map(toSquare));
    this.#squares.forEach((el, sq) => {
      const piece = pieces[sq];
      const isTarget = targets.has(sq);
      const isSelected = sq === this.#selected;
      el.classList.toggle("last", lastSquares.includes(sq));
      el.classList.toggle("selected", isSelected);
      el.classList.toggle("check", sq === checked);
      el.classList.toggle("target", isTarget);
      el.classList.toggle("occupied", piece !== null);
      el.setAttribute("aria-selected", String(isSelected));
      const words = [squareName(sq)];
      if (piece) words.push(`${COLOR_NAMES[piece[0]]} ${PIECE_NAMES[piece[1]]}`);
      if (sq === checked) words.push("şah altında");
      if (isTarget) words.push("gidebilir");
      el.setAttribute("aria-label", words.join(", "));

      const img = el.querySelector(".piece");
      if (img?.getAttribute("src") === (piece && `pieces/${piece}.svg`)) return;
      img?.remove();
      if (piece) el.append(pieceImage(piece, "piece"));
    });
  }

  // Slides the piece that has just arrived on `to` from `from`.
  #slide(from, to) {
    const img = this.#squares[to].querySelector(".piece");
    if (!img || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const a = this.#squares[from].getBoundingClientRect();
    const b = this.#squares[to].getBoundingClientRect();
    img.classList.remove("moving");
    img.style.transform = `translate(${a.left - b.left}px, ${a.top - b.top}px)`;
    img.getBoundingClientRect(); // apply the start position before moving on
    img.classList.add("moving");
    img.style.transform = "";
    img.addEventListener("transitionend", () => img.classList.remove("moving"), { once: true });
  }

  #squareAt(x, y) {
    const rect = this.#el.getBoundingClientRect();
    if (x < rect.left || x >= rect.right || y < rect.top || y >= rect.bottom) return null;
    const col = Math.floor(((x - rect.left) / rect.width) * 8);
    const row = Math.floor(((y - rect.top) / rect.height) * 8);
    return this.#orientation === "w" ? (7 - row) * 8 + col : row * 8 + 7 - col;
  }

  // Where a square is on the screen, in squares from the top left.
  #place(sq) {
    const file = sq % 8;
    const rank = Math.floor(sq / 8);
    return this.#orientation === "w" ? [file, 7 - rank] : [7 - file, rank];
  }

  // Making moves

  #movesFrom(sq) {
    const name = squareName(sq);
    return this.#shown.legal.filter((move) => move.startsWith(name));
  }

  #canLift(sq) {
    const { pieces, movable } = this.#shown;
    return movable !== null && pieces[sq]?.[0] === movable;
  }

  #select(sq) {
    this.#selected = sq;
    this.#draw();
  }

  // Lets go of the selected piece and closes the choice of a promotion.
  #putDown() {
    this.#chooser.hidden = true;
    if (this.#selected !== null) this.#select(null);
  }

  // Makes the move between two squares, if there is one. Returns whether there
  // was.
  #tryMove(from, to, animated) {
    if (this.#shown.movable === null) return false;
    const moves = this.#movesFrom(from).filter((move) => toSquare(move) === to);
    if (moves.length === 0) return false;
    if (moves.length > 1) {
      this.#choosePromotion(moves, animated);
    } else {
      this.#putDown();
      this.#onMove(moves[0], animated);
    }
    return true;
  }

  // Shows a column of the four pieces over the promotion square.
  #choosePromotion(moves, animated) {
    const [col, row] = this.#place(toSquare(moves[0]));
    const atTop = row === 0;
    this.#chooser.style.left = `${col * 12.5}%`;
    this.#chooser.style.top = atTop ? "0" : "auto";
    this.#chooser.style.bottom = atTop ? "auto" : "0";
    const letters = atTop ? ["q", "n", "r", "b"] : ["b", "r", "n", "q"];
    const buttons = letters.map((letter) => {
      const type = letter.toUpperCase();
      const button = document.createElement("button");
      button.type = "button";
      button.setAttribute("aria-label", PIECE_NAMES[type]);
      button.append(pieceImage(this.#shown.movable + type, ""));
      button.addEventListener("click", () => {
        const move = moves.find((candidate) => candidate.endsWith(letter));
        this.#putDown();
        this.#onMove(move, animated);
      });
      return button;
    });
    this.#chooser.replaceChildren(...buttons);
    this.#chooser.hidden = false;
    buttons[atTop ? 0 : 3].focus();
  }

  // Keyboard: the arrows walk over the squares, Enter and Space pick up a
  // piece and put it down again.

  #moveCursor(sq) {
    if (this.#cursor !== null) this.#squares[this.#cursor].tabIndex = -1;
    this.#cursor = sq;
    this.#squares[sq].tabIndex = 0;
  }

  #keyDown(event) {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const step = KEYS[event.key];
    if (step) {
      event.preventDefault();
      const [col, row] = this.#place(this.#cursor);
      const [nextCol, nextRow] = [col + step[0], row + step[1]];
      if (nextCol < 0 || nextCol > 7 || nextRow < 0 || nextRow > 7) return;
      const sq = this.#orientation === "w" ? (7 - nextRow) * 8 + nextCol : nextRow * 8 + 7 - nextCol;
      this.#squares[sq].focus();
    } else if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      const sq = this.#cursor;
      const selected = this.#selected;
      if (selected !== null && selected !== sq && this.#tryMove(selected, sq, true)) return;
      this.#select(sq !== selected && this.#canLift(sq) ? sq : null);
    }
  }

  // Pointer: tap a piece and then a square, or drag it.

  #pointerDown(event) {
    if (event.button === 2) {
      this.#startMark(event);
      return;
    }
    if (!event.isPrimary || event.button > 0) return;
    this.#marks = [];
    this.#drawMarks();
    this.#chooser.hidden = true;
    const sq = this.#squareAt(event.clientX, event.clientY);
    if (sq === null || this.#shown.movable === null) return;
    event.preventDefault();
    this.#moveCursor(sq);

    const selected = this.#selected;
    if (selected !== null && selected !== sq && this.#tryMove(selected, sq, true)) return;
    if (!this.#canLift(sq)) {
      this.#putDown();
      return;
    }
    this.#select(sq);
    this.#drag = {
      id: event.pointerId,
      from: sq,
      start: [event.clientX, event.clientY],
      wasSelected: selected === sq,
      ghost: null,
      over: null,
    };
    this.#capture(event);
  }

  #capture(event) {
    try {
      this.#el.setPointerCapture(event.pointerId);
    } catch {
      // The pointer is already gone; what it began ends on the next event.
    }
  }

  #pointerMove(event) {
    const sq = this.#squareAt(event.clientX, event.clientY);
    if (event.pointerId === this.#marking?.id) {
      if (sq !== this.#marking.to) {
        this.#marking.to = sq;
        this.#drawMarks();
      }
      return;
    }
    const drag = this.#drag;
    if (event.pointerId !== drag?.id) return;
    if (!drag.ghost) {
      const [x, y] = drag.start;
      if (Math.hypot(event.clientX - x, event.clientY - y) < DRAG_DISTANCE) return;
      const home = this.#squares[drag.from];
      drag.ghost = pieceImage(this.#shown.pieces[drag.from], "ghost");
      drag.ghost.style.width = drag.ghost.style.height = `${home.getBoundingClientRect().width}px`;
      document.body.append(drag.ghost);
      home.querySelector(".piece").classList.add("lifted");
    }
    drag.ghost.style.left = `${event.clientX}px`;
    drag.ghost.style.top = `${event.clientY}px`;
    if (sq !== drag.over) {
      this.#squares[drag.over]?.classList.remove("hover");
      this.#squares[sq]?.classList.add("hover");
      drag.over = sq;
    }
  }

  #pointerEnd(event, dropped) {
    if (event.pointerId === this.#marking?.id) {
      this.#endMark(dropped);
      return;
    }
    const drag = this.#drag;
    if (event.pointerId !== drag?.id) return;
    this.#cancelDrag();
    if (!dropped) return;
    if (drag.ghost) {
      const to = this.#squareAt(event.clientX, event.clientY);
      if (to !== null && to !== drag.from) this.#tryMove(drag.from, to, false);
    } else if (drag.wasSelected) {
      // A second tap on the selected piece puts it back down.
      this.#putDown();
    }
  }

  #cancelDrag() {
    const drag = this.#drag;
    this.#drag = null;
    if (!drag) return;
    this.#squares[drag.over]?.classList.remove("hover");
    this.#squares[drag.from].querySelector(".piece")?.classList.remove("lifted");
    drag.ghost?.remove();
  }

  // Marks

  #startMark(event) {
    const sq = this.#squareAt(event.clientX, event.clientY);
    if (sq === null) return;
    event.preventDefault();
    this.#marking = { from: sq, to: sq, color: markColor(event), id: event.pointerId };
    this.#capture(event);
    this.#drawMarks();
  }

  #endMark(keep) {
    const { from, to, color } = this.#marking;
    this.#marking = null;
    if (keep && to !== null) {
      const same = this.#marks.findIndex((mark) => mark.from === from && mark.to === to);
      if (same < 0) this.#marks.push({ from, to, color });
      else if (this.#marks[same].color === color) this.#marks.splice(same, 1);
      else this.#marks[same] = { from, to, color };
    }
    this.#drawMarks();
  }

  #drawMarks() {
    const shown = [];
    if (this.#pointed) {
      const { move, color } = this.#pointed;
      shown.push({ from: fromSquare(move), to: toSquare(move), color });
    }
    shown.push(...this.#marks);
    if (this.#marking && this.#marking.to !== null) shown.push(this.#marking);
    this.#arrowsEl.replaceChildren(...shown.map((mark) => this.#markElement(mark)));
  }

  #badgeElement({ square, sign, name }, isNew) {
    const [col, row] = this.#place(square);
    // Not over the edge of the board.
    const [cx, cy] = [Math.min(col + 0.92, 7.78), Math.max(row + 0.08, 0.22)];
    // Drawn a hundred times as large, since tiny letters come out badly.
    const group = svgElement("g", { class: `badge ${name}`, transform: `translate(${cx} ${cy}) scale(0.01)` });
    const disc = svgElement("g", { class: isNew ? "disc new" : "disc" });
    const text = svgElement("text", { "text-anchor": "middle", "dominant-baseline": "central" });
    text.textContent = sign;
    disc.append(svgElement("circle", { r: 21 }), text);
    if (isNew) group.append(svgElement("circle", { class: "burst", r: 21 }));
    group.append(disc);
    return group;
  }

  #markElement({ from, to, color }) {
    const group = svgElement("g", { class: `mark ${color}` });
    const [x1, y1] = this.#place(from).map((n) => n + 0.5);
    if (from === to) {
      group.append(svgElement("circle", { cx: x1, cy: y1, r: 0.46, "stroke-width": 0.07 }));
      return group;
    }
    // A shaft from the centre of one square and a head ending at the centre of
    // the other.
    const [x2, y2] = this.#place(to).map((n) => n + 0.5);
    const length = Math.hypot(x2 - x1, y2 - y1);
    const [dx, dy] = [(x2 - x1) / length, (y2 - y1) / length];
    const [headLength, headWidth] = [0.42, 0.24];
    const [bx, by] = [x2 - dx * headLength, y2 - dy * headLength];
    const corner = (side) => `${bx - side * dy * headWidth},${by + side * dx * headWidth}`;
    group.append(
      svgElement("line", { x1, y1, x2: bx, y2: by, "stroke-width": 0.16 }),
      svgElement("polygon", { points: `${x2},${y2} ${corner(1)} ${corner(-1)}` })
    );
    return group;
  }
}
