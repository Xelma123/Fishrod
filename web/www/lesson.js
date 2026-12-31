// Draws an exercise (see trainer.js) and the statistics of the player's
// mistakes.

import { inTurkish, moveNumber } from "./chess.js";
import { element } from "./dom.js";
import { whiteChances } from "./score.js";
import { dayText, nameOf } from "./shelf.js";
import { KINDS, reasonText } from "./words.js";

// Why a move of `color` was wrong, in words.
function reasonOf(why, color) {
  const [before, after] = [why.best, why.played].map(({ score }) => whiteChances(score));
  return color === "w" ? reasonText(why, before, after) : reasonText(why, 100 - before, 100 - after);
}

// What to say in one line.
export function lessonTitle({ exercise, state, attempt }) {
  if (!exercise) return "Bugünlük bu kadar";
  switch (state) {
    case "judging":
      return "Bakıyorum…";
    case "wrong":
      return `${inTurkish(attempt.san)} olmadı, yeniden dene`;
    case "solved":
      return attempt?.san ? `${inTurkish(attempt.san)}: bu da olur` : "Doğru!";
    case "shown":
      return `Çözüm: ${inTurkish(exercise.why.best.san[0])}`;
    default:
      return "Daha iyi bir hamle bul";
  }
}

// The text below it: what happened in the game, or why a move was wrong.
export function lessonText({ exercise, state, attempt, waiting }, library, today) {
  if (!exercise) return restText(library, today);
  if (state === "wrong") return reasonOf(attempt.why, exercise.color);
  const { played, moves, why, color } = exercise;
  const move = `${moveNumber(moves.length + 1, true)} ${inTurkish(played.san)}`;
  if (state === "solved" || state === "shown") {
    const best = attempt?.san ? ` Fishrod'un seçimi: ${inTurkish(why.best.san[0])}.` : "";
    return `Oyunda ${move} oynamıştın. ${reasonOf(why, color)}${best}`;
  }
  const game = library.games.get(exercise.game);
  const opponent = game ? nameOf(game, color === "w" ? "b" : "w") : null;
  const when = [game?.date && dayText(game.date, today), opponent && `${opponent} karşısında`].filter(Boolean).join(", ");
  const left = waiting.length > 0 ? ` Sırada ${waiting.length} konum daha var.` : "";
  return `${when ? `${when}: burada` : "Burada"} ${move} oynamıştın.${left}`;
}

function restText(library, today) {
  const days = [...library.exercises.values()].map(({ due }) => due).filter((due) => due !== null).sort();
  if (days.length > 0) return `Sıradaki tekrar: ${dayText(days[0], today)}. Hatalarına 1, 3, 7 ve 21 gün sonra yeniden bakarsın.`;
  if (library.exercises.size > 0) return "Bütün hatalarını öğrendin. Yeni bir oyun oyna!";
  return "Henüz çalışacak bir hata yok. Bir oyunu Analiz'de incele; hataların buraya gelir.";
}

// The most frequent kinds of mistakes as bars, and advice about the first.
export function drawStatistics(el, { games, kinds }) {
  el.hidden = kinds.length === 0;
  if (el.hidden) return;
  const most = kinds[0][1];
  const rows = kinds.slice(0, 5).map(([kind, count]) => {
    const row = element("li", "kind");
    const bar = element("span", "kind-bar");
    bar.style.width = `${(100 * count) / most}%`;
    const track = element("span", "kind-track");
    track.append(bar);
    row.append(element("span", "kind-name", KINDS[kind][0]), track, element("span", "kind-count", String(count)));
    return row;
  });
  const list = element("ul", "kinds");
  list.append(...rows);
  const [name, advice] = KINDS[kinds[0][0]];
  const title = element("h2", "", "En sık hataların");
  title.append(element("span", "", ` son ${games} oyunda`));
  const text = element("p", "advice");
  text.append(element("strong", "", `${name}: `), advice);
  el.replaceChildren(title, list, text);
}
