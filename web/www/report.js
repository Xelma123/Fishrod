// Draws the review of a game: how accurately each side has played, and what
// there is to say about the current move.

import { inTurkish, moveNumber } from "./chess.js";
import { element } from "./dom.js";
import { isMistake } from "./review.js";
import { scoreText } from "./score.js";
import { LABEL_NAMES, verdictText } from "./words.js";

// The usual signs of chess books, where there are any.
export const SIGNS = { brilliant: "!!", only: "!", best: "✓", inaccuracy: "?!", mistake: "?", blunder: "??" };
const ACCURACY_HINT =
  "Doğruluk: hamlelerin en iyi hamlelere ne kadar yakın olduğu. Ölçen Fishrod olduğu için kendi yüzdesi olduğundan yüksek çıkar.";
// The labels that the summary counts.
const COUNTED = ["brilliant", "inaccuracy", "mistake", "blunder"];

// A label's sign in its color.
export function signOf(label) {
  const el = element("span", `sign ${label}`, SIGNS[label] ?? "");
  el.title = LABEL_NAMES[label];
  return el;
}

// Draws the summary (see `summarize`): `names` are those of white and black.
export function drawSummary(el, summary, names) {
  const sides = ["w", "b"].map((color) => {
    const { accuracy, counts } = summary[color];
    const side = element("div", "summary-side");
    const head = element("div", "summary-head");
    head.append(element("span", `summary-color ${color}`), element("span", "summary-name", names[color]));
    const value = element("strong", "summary-value", accuracy === null ? "–" : `%${Math.round(accuracy)}`);
    value.title = ACCURACY_HINT;
    const list = element("div", "summary-counts");
    for (const label of COUNTED) {
      const count = element("span", "summary-count", String(counts[label] ?? 0));
      count.prepend(signOf(label));
      count.title = LABEL_NAMES[label];
      list.append(count);
    }
    side.append(head, value, list);
    return side;
  });
  el.replaceChildren(...sides);
}

// Draws what there is to say about the move of a node, and returns whether
// there is anything. `onBetter` is called when the better move is tapped.
export function drawCard(el, node, onBetter) {
  if (!node.verdict) return false;
  const { title, text, better } = verdictText(node);
  const { label } = node.verdict;
  const head = element("div", "card-head");
  head.append(signOf(label), element("strong", "", `${moveNumber(node.ply, true)} ${inTurkish(node.san)} · ${title}`));
  const [before, after] = [node.parent.checked.score, node.checked.score];
  if (before && after) head.append(element("span", "card-scores", `${scoreText(before, 1)} → ${scoreText(after, 1)}`));
  el.replaceChildren(head, element("p", "card-text", text));
  if (better) {
    const button = element("button", isMistake(node) ? "card-better" : "card-better mild", "Daha iyisi: ");
    button.type = "button";
    button.append(element("b", "", inTurkish(better)));
    button.addEventListener("click", onBetter);
    el.append(button);
  }
  return true;
}
