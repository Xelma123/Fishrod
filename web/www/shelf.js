// Draws the list of games, and says who played them.

import { element } from "./dom.js";
import { levelOf } from "./levels.js";

const COLORS = { w: "Beyaz", b: "Siyah" };

// The name of a side of a game (see library.js), and what else there is to
// say about it.
export function nameOf(game, color) {
  if (color === game.me) return "Sen";
  if (game.source === "fishrod") return "Fishrod";
  return (color === "w" ? game.white : game.black) || COLORS[color];
}

export function detailsOf(game, color) {
  const isEngine = game.source === "fishrod" && color !== game.me;
  const rating = game.ratings?.[color];
  return [COLORS[color], isEngine && levelOf(game.level).name, rating].filter(Boolean).join(" · ");
}

// The result as the player sees it: [words, class].
function resultOf({ result, me }) {
  if (result === "1/2-1/2") return ["Berabere", "drawn"];
  if (result === "*") return ["Yarım", "drawn"];
  if (!me) return [result, "drawn"];
  return (result === "1-0") === (me === "w") ? ["Kazandın", "won"] : ["Kaybettin", "lost"];
}

// A day as people write it, "31 Aralık" or "31 Aralık 2025".
export function dayText(date, today) {
  const isThisYear = date.slice(0, 4) === today.slice(0, 4);
  const style = { day: "numeric", month: "long", year: isThisYear ? undefined : "numeric", timeZone: "UTC" };
  return new Intl.DateTimeFormat("tr", style).format(new Date(date));
}

function titleOf(game) {
  if (game.source === "fishrod") return `Fishrod · ${levelOf(game.level).name}`;
  if (game.me) return nameOf(game, game.me === "w" ? "b" : "w");
  return `${nameOf(game, "w")} – ${nameOf(game, "b")}`;
}

// Draws games as a list. `onOpen` and `onRemove` are called with the game that
// is tapped; removing one takes a second tap.
export function drawGames(el, games, today, { onOpen, onRemove }) {
  const rows = games.map((game) => {
    const row = element("li", "game");
    const open = element("button", "game-open");
    open.type = "button";
    const [result, outcome] = resultOf(game);
    const details = [
      game.date && dayText(game.date, today),
      `${Math.ceil(game.moves.length / 2)} hamle`,
      game.me && game.accuracy ? `doğruluk %${Math.round(game.accuracy[game.me])}` : game.review ? "incelendi" : null,
    ];
    open.append(
      element("span", "game-title", titleOf(game)),
      element("span", `game-result ${outcome}`, result),
      element("span", "game-details", details.filter(Boolean).join(" · "))
    );
    open.addEventListener("click", () => onOpen(game));
    const remove = element("button", "game-remove", "×");
    remove.type = "button";
    remove.setAttribute("aria-label", `${titleOf(game)}: sil`);
    remove.addEventListener("click", () => {
      if (remove.classList.contains("confirm")) {
        onRemove(game);
        return;
      }
      remove.classList.add("confirm");
      remove.textContent = "Sil?";
      setTimeout(() => {
        remove.classList.remove("confirm");
        remove.textContent = "×";
      }, 3000);
    });
    row.append(open, remove);
    return row;
  });
  if (rows.length === 0) {
    rows.push(element("li", "games-empty", "Burada biten oyunların durur. Başka yerde oynadığın oyunları da ekleyebilirsin."));
  }
  el.replaceChildren(...rows);
}
