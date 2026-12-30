// The page: puts together the engine, the game and the board, and draws what
// stands around the board.

import { Board, COLOR_NAMES } from "./board.js";
import { opposite } from "./chess.js";
import { Engine } from "./engine.js";
import { Game } from "./game.js";
import { LEVELS, levelOf } from "./levels.js";
import { pgnDate, writePgn } from "./pgn.js";

const STORAGE_KEY = "fishrod.game.v1";
const PIECE_VALUES = { P: 1, N: 3, B: 3, R: 5, Q: 9, K: 0 };

const $ = (id) => document.getElementById(id);
const capitalized = (text) => text[0].toLocaleUpperCase("tr") + text.slice(1);
const colorName = (color) => capitalized(COLOR_NAMES[color]);

const engine = new Engine();
const game = new Game(engine, onChange);
const board = new Board({ board: $("board"), marks: $("marks"), chooser: $("promotion") }, (move, animated) => {
  animate = animated;
  game.play(move);
});
// The color at the bottom of the board.
let orientation = "w";
// Whether the player's move should slide: not after dragging the piece there
// by hand.
let animate = true;
// Whether the engine has loaded and answered.
let loaded = false;

function onChange({ moved = null, ended = false }) {
  loaded ||= game.settled;
  const isEngines = moved !== null && game.isPlayersTurn;
  render(isEngines || animate ? moved : null);
  if (moved !== null) animate = true;
  if (game.failure) console.error(game.failure);
  save();
  if (ended) showResult();
}

// Drawing

function render(moved = null) {
  const { fen, board: pieces, legal, turn, check } = game.position;
  board.show({
    fen,
    pieces,
    legal,
    movable: game.canMove ? game.player : null,
    last: game.moves.at(-1) ?? null,
    checked: check ? pieces.indexOf(turn + "K") : null,
    orientation,
    moved,
  });
  renderPlayers();
  renderMoves();
  renderStatus();
  $("take-back").disabled = !game.canTakeBack;
  $("resign").disabled = !game.canResign || game.failure !== null;
  $("copy-pgn").disabled = game.position.san.length === 0;
  $("retry").hidden = game.failure === null || game.failure.reason === "unsupported";
}

function renderPlayers() {
  const counts = { w: {}, b: {} };
  const material = { w: 0, b: 0 };
  for (const piece of game.position.board) {
    if (!piece) continue;
    const [color, type] = piece;
    counts[color][type] = (counts[color][type] ?? 0) + 1;
    material[color] += PIECE_VALUES[type];
  }
  const sides = { "player-bottom": orientation, "player-top": opposite(orientation) };
  for (const [id, color] of Object.entries(sides)) {
    const el = $(id);
    const isPlayer = color === game.player;
    const level = isPlayer ? "" : ` · ${levelOf(game.level).name}`;
    el.querySelector(".name").textContent = isPlayer ? "Sen" : "Fishrod";
    el.querySelector(".tag").textContent = colorName(color) + level;
    el.querySelector(".thinking").hidden = isPlayer || !game.thinking;

    // The pieces this side has more of than the opponent, shown as the
    // opponent's pieces it is ahead by, and its material lead. Counting the
    // difference rather than what is missing keeps promotions right.
    const captured = el.querySelector(".captured");
    captured.replaceChildren();
    const them = opposite(color);
    for (const type of ["Q", "R", "B", "N", "P"]) {
      const surplus = Math.max(0, (counts[color][type] ?? 0) - (counts[them][type] ?? 0));
      for (let i = 0; i < surplus; i++) {
        const img = document.createElement("img");
        img.src = `pieces/${them}${type}.svg`;
        img.alt = "";
        captured.append(img);
      }
    }
    const lead = material[color] - material[them];
    if (lead > 0) {
      const span = document.createElement("span");
      span.className = "advantage";
      span.textContent = `+${lead}`;
      captured.append(span);
    }
  }
}

function renderMoves() {
  const list = $("moves");
  const { san } = game.position;
  if (san.length === 0) {
    const empty = document.createElement("li");
    empty.className = "moves-empty";
    empty.textContent = game.player === "w" ? "İlk hamle senin." : "İlk hamle Fishrod'un.";
    list.replaceChildren(empty);
    return;
  }
  const span = (className, text) => {
    const el = document.createElement("span");
    el.className = className;
    el.textContent = text;
    return el;
  };
  const rows = [];
  for (let i = 0; i < san.length; i += 2) {
    const row = document.createElement("li");
    row.append(span("number", `${i / 2 + 1}.`));
    for (const j of [i, i + 1]) row.append(span(j === san.length - 1 ? "move current" : "move", san[j] ?? ""));
    rows.push(row);
  }
  list.replaceChildren(...rows);
  list.scrollTop = list.scrollHeight;
}

const FAILURES = {
  load: "Motor indirilemedi. İnternet bağlantını kontrol edip yeniden dene.",
  unsupported: "Bu tarayıcı Fishrod'u çalıştıramıyor. Tarayıcını güncelleyip yeniden dene.",
};

// What to say about the game, or null to leave it at what was said last: the
// new position takes the engine a moment, which is not worth mentioning.
function statusText() {
  if (game.failure) return FAILURES[game.failure.reason] ?? "Motor durdu. Oyunun duruyor; yeniden dene.";
  if (game.isOver) return `${resultTexts().title} · ${game.result.code}`;
  if (game.thinking) return "Fishrod düşünüyor…";
  if (!game.settled) return loaded ? null : "Motor yükleniyor…";
  const answer = game.moves.length > 0 && game.isPlayersTurn ? `Fishrod: ${game.position.san.at(-1)}. ` : "";
  return `${answer}${game.position.check ? "Şah! " : ""}Sıra sende.`;
}

function renderStatus() {
  const text = statusText();
  // Only when it changes, since screen readers read every change out.
  if (text !== null && $("status").textContent !== text) $("status").textContent = text;
}

// How the game ended, in words.
function resultTexts() {
  const { reason, winner } = game.result;
  const youWon = winner === game.player;
  const texts = {
    resigned: ["Teslim oldun", "Fishrod kazandı."],
    checkmate: youWon ? ["Mat ettin", "Tebrikler, Fishrod'u yendin."] : ["Mat oldun", "Fishrod kazandı."],
    stalemate: ["Pat", "Sırası gelen taraf şah altında değil ama oynayacak hamlesi yok. Oyun berabere."],
    fifty: ["50 hamle kuralı", "Son 50 hamlede taş alınmadı, piyon oynanmadı. Oyun berabere."],
    repetition: ["Üç kez tekrar", "Aynı pozisyon üçüncü kez oluştu. Oyun berabere."],
    material: ["Yetersiz materyal", "İki tarafın da mat edecek kadar taşı kalmadı. Oyun berabere."],
  };
  const [title, text] = texts[reason];
  return { title, text };
}

// Saving: the game survives closing the page.

function save() {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify({ ...game.save(), orientation }));
  } catch {
    // Private browsing or full storage: the game just will not be kept.
  }
}

function saved() {
  try {
    return JSON.parse(localStorage.getItem(STORAGE_KEY));
  } catch {
    return null;
  }
}

// PGN

function pgn() {
  const name = (color) => (color === game.player ? "Sen" : `Fishrod (${levelOf(game.level).name})`);
  const code = game.result?.code ?? "*";
  const tags = [
    ["Event", "Fishrod'a karşı"],
    ["Site", location.host || "Fishrod"],
    ["Date", pgnDate(game.date)],
    ["Round", "-"],
    ["White", name("w")],
    ["Black", name("b")],
    ["Result", code],
  ];
  return writePgn(tags, game.position.san, code);
}

async function copyPgn() {
  const text = pgn();
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const area = document.createElement("textarea");
    area.value = text;
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.append(area);
    area.select();
    document.execCommand("copy");
    area.remove();
  }
  toast("PGN panoya kopyalandı.");
}

// Dialogs and messages

function openNewGame() {
  const form = $("new-game-form");
  form.elements.color.value = game.player;
  form.elements.level.value = game.level;
  $("new-game-dialog").showModal();
}

function newGame(color, level) {
  const player = color === "random" ? (Math.random() < 0.5 ? "w" : "b") : color;
  orientation = player;
  game.begin({ player, level });
}

function showResult() {
  const { title, text } = resultTexts();
  $("result-title").textContent = title;
  $("result-text").textContent = text;
  const dialog = $("result-dialog");
  if (!dialog.open) dialog.showModal();
}

let toastTimer;
function toast(text) {
  const el = $("toast");
  el.textContent = text;
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (el.hidden = true), 2200);
}

function buildLevels() {
  for (const level of LEVELS) {
    const label = document.createElement("label");
    label.innerHTML = '<input type="radio" name="level"><span><strong></strong><small></small></span>';
    label.querySelector("input").value = level.id;
    label.querySelector("strong").textContent = level.name;
    label.querySelector("small").textContent = level.text;
    $("levels").append(label);
  }
}

// Resigning takes a second tap, so a stray tap cannot end the game.
let resignTimer;
function onResign() {
  const button = $("resign");
  const sure = button.classList.toggle("confirm");
  clearTimeout(resignTimer);
  button.textContent = sure ? "Emin misin?" : "Teslim ol";
  if (sure) resignTimer = setTimeout(onDoubt, 3000);
  else game.resign();
}

function onDoubt() {
  clearTimeout(resignTimer);
  $("resign").classList.remove("confirm");
  $("resign").textContent = "Teslim ol";
}

function bind() {
  $("new-game").addEventListener("click", openNewGame);
  $("new-game-top").addEventListener("click", openNewGame);
  $("take-back").addEventListener("click", () => game.takeBack());
  $("resign").addEventListener("click", onResign);
  $("retry").addEventListener("click", () => game.retry());
  $("copy-pgn").addEventListener("click", copyPgn);
  $("flip").addEventListener("click", () => {
    orientation = opposite(orientation);
    render();
    save();
  });

  // The dialogs act on the button pressed, as the form is submitted; the
  // form then closes its dialog by itself (method="dialog").
  $("new-game-form").addEventListener("submit", (event) => {
    if (event.submitter?.value !== "start") return;
    onDoubt();
    const { color, level } = event.currentTarget.elements;
    newGame(color.value, level.value);
  });
  $("result-dialog").querySelector("form").addEventListener("submit", (event) => {
    const value = event.submitter?.value;
    if (value === "pgn") copyPgn();
    // Once this dialog has closed.
    if (value === "new") setTimeout(openNewGame);
  });
}

// Offline use and installing as an app (sw.js). A new version is stored in the
// background and waits until the player lets it take over, so that the files
// of two versions never meet in one page.
async function keepOffline() {
  const { serviceWorker } = navigator;
  if (!serviceWorker) return;
  // Not while developing on this machine, where stored copies would hide every
  // change.
  if (["localhost", "127.0.0.1", "[::1]"].includes(location.hostname)) return;
  const wasControlled = serviceWorker.controller !== null;
  serviceWorker.addEventListener("controllerchange", () => {
    if (wasControlled) location.reload();
  });
  const registration = await serviceWorker.register("sw.js");
  const offer = () => {
    $("update").hidden = !(registration.waiting && serviceWorker.controller);
  };
  offer();
  registration.addEventListener("updatefound", () => {
    registration.installing.addEventListener("statechange", offer);
  });
  $("update-now").addEventListener("click", () => registration.waiting?.postMessage("take over"));
}

buildLevels();
bind();
const last = saved();
orientation = last?.orientation === "b" ? "b" : "w";
game.resume(last);
keepOffline().catch((error) => console.warn("Service worker:", error));
