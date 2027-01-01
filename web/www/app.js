// The page: puts together the engine, the games, the board and the views, and
// draws what stands around the board.
//
// There are four views: "play" for the game against Fishrod, "study" for
// looking at a game move by move, "games" for the library, and "drill" for
// working on the mistakes made in earlier games.

import { Analyst } from "./analysis.js";
import { Board, COLOR_NAMES } from "./board.js";
import { START_FEN, fromSquare, inTurkish, opposite, plyOf, toSquare } from "./chess.js";
import { element } from "./dom.js";
import { Engine } from "./engine.js";
import { LineList, barOf, drawBar } from "./evaluation.js";
import { Game, today } from "./game.js";
import { Graph } from "./graph.js";
import { Importer } from "./importer.js";
import { drawStatistics, lessonText, lessonTitle } from "./lesson.js";
import { LEVELS, levelOf } from "./levels.js";
import { Library } from "./library.js";
import { MoveList } from "./moves.js";
import { pgnDate, writePgn } from "./pgn.js";
import { SIGNS, drawCard, drawSummary } from "./report.js";
import { Reviewer, colorOf, isMistake, packReview, summarize, unpackReview } from "./review.js";
import { finalScore, verdict } from "./score.js";
import { detailsOf, drawGames, nameOf } from "./shelf.js";
import { Speaker } from "./sound.js";
import { openStores } from "./stores.js";
import { Study } from "./study.js";
import { Trainer } from "./trainer.js";
import { MoveTree } from "./tree.js";

const STORAGE_KEY = "fishrod.game.v1";
const HELP_KEY = "fishrod.help.v1";
const NAMES_KEY = "fishrod.names.v1";
const PIECE_VALUES = { P: 1, N: 3, B: 3, R: 5, Q: 9, K: 0 };
// How many lines of the engine are shown.
const LINES = 3;
// How many games of the library are listed at a time.
const SHELF = 60;
// A game that is given up for a new one is kept if it has come this far.
const WORTH_KEEPING = 10;
// Fishrod answers only once the player has seen the sign on their own move:
// it waits this long for the move to be judged, and then for it to be seen.
const JUDGING_MS = 1000;
const SEEING_MS = 700;

const $ = (id) => document.getElementById(id);

const game = new Game(new Engine(), onGameChange, { pause: pauseForSigns });
// Everything else has engines of its own, so that it never gets in the way of
// the game. One knows the rules and always answers at once; the others search.
// Each only starts when it is needed.
const rules = new Engine();
const study = new Study({ rules, analyst: new Analyst(new Engine()) }, onStudyChange);
const reviewer = new Reviewer(new Engine(), onReviewChange);
const library = new Library();
const trainer = new Trainer({ engine: new Engine(), library, today }, onTrainerChange);

const board = new Board({ board: $("board"), marks: $("marks"), chooser: $("promotion") }, (move, animated) => {
  animate = animated;
  if (view === "study") study.play(move);
  else if (view === "drill") trainer.play(move);
  else game.play(move);
});
const moveList = new MoveList($("moves"), (node) => study.go(node));
const lineList = new LineList($("lines"), LINES, (from, line, count) => {
  if (view !== "study") showView("study");
  study.walk(from, line, count);
});
const graph = new Graph($("graph"), (node) => study.go(node));
const speaker = new Speaker();
const importer = new Importer($("import-dialog"), {
  rules,
  names: knownNames,
  onGames: addGames,
  onPosition: (fen) => openGame({ id: null, source: "position", me: null, result: "*", fen, moves: [], san: [] }),
});

let view = "play";
// A game that has been opened from the library, or null while the study is
// about the game being played.
let opened = null;

// What the engine shows: the evaluation bar, an arrow for the best move, and
// its best lines. While playing that is only for those who ask, and once a
// game has been reviewed there is something better to read than lines. The
// signs on moves say what a move was worth once it has been made, and a
// brilliant one can be heard.
const help = {
  play: { bar: false, arrow: false, lines: false, signs: true, sound: true },
  study: { bar: true, arrow: true, lines: true },
  review: { bar: true, arrow: true, lines: false },
};
const NO_HELP = Object.freeze({ bar: false, arrow: false, lines: false });
const toggles = {
  bar: $("toggle-bar"),
  arrow: $("toggle-arrow"),
  lines: $("toggle-lines"),
  signs: $("toggle-signs"),
  sound: $("toggle-sound"),
};
// The review of the game being studied, as soon as there is one.
let summary = null;
const currentHelp = () => help[view === "study" && summary ? "review" : view] ?? NO_HELP;

// The color at the bottom of the board while playing and while studying.
const orientations = { play: "w", study: "w" };
function orientation() {
  if (view === "drill" && trainer.exercise) return trainer.exercise.color;
  return orientations[view === "study" ? "study" : "play"];
}

// Whether the player's move should slide: not after dragging the piece there
// by hand.
let animate = true;
// Whether the engine has loaded and answered.
let loaded = false;
// What the bar shows until the engine knows better.
let evaluation = barOf({ cp: 0 });

// The game being played, as the library keeps it.
const played = () => ({
  id: game.id,
  source: "fishrod",
  date: game.date,
  me: game.player,
  level: game.level,
  result: game.result?.code ?? "*",
  fen: null,
  moves: [...game.moves],
  san: game.position.san,
});

// The game that the current view is about.
function subject() {
  if (view === "study" && opened) return opened;
  if (view === "drill" && trainer.exercise) return library.games.get(trainer.exercise.game) ?? played();
  return played();
}

// Changes

// A move slides on the board unless it has been dragged there.
function renderMove(moved, isAnimated = animate) {
  render(isAnimated ? moved : null);
  if (moved !== null) animate = true;
}

function onGameChange({ moved = null, ended = false }) {
  loaded ||= game.settled;
  study.follow(game.moves, game.settled ? game.position : null);
  if (view === "play") renderMove(moved, animate || game.isPlayersTurn);
  else render();
  if (moved !== null && game.settled) judgeMove(study.playing.end);
  if (game.failure) console.error(game.failure);
  save();
  if (game.isOver && (ended || !library.games.has(game.id))) keep(played());
  if (ended) showResult();
}

function onStudyChange({ moved = null, found = false }) {
  if (study.failure) console.error(study.failure);
  if (found) drawSoon();
  else if (view === "study") renderMove(moved);
}

function onReviewChange() {
  if (reviewer.failure) console.error(reviewer.failure);
  rest();
  if (view !== "drill") drawSoon(render);
}

function onTrainerChange({ moved }) {
  if (trainer.failure) console.error(trainer.failure);
  if (view === "drill") renderMove(moved);
}

// One search at a time is enough, and none while nobody is looking.
function rest() {
  study.rest(document.hidden || reviewer.progress !== null);
}

// Signs on the moves while playing

// Every move is judged as soon as it has been made, one after the other. Until
// that is done, what it seems to be worth may still change.
let judged = Promise.resolve();
let judging = null;
function judgeMove(node) {
  const tree = study.playing;
  const judge = async () => {
    const isWanted = view === "play" && (help.play.signs || help.play.sound);
    if (!isWanted || tree !== study.playing || !node.parent || node.verdict) return;
    judging = node;
    await reviewer.follow(tree, node, game.player);
    judging = null;
    save();
    drawSoon(render);
    if (help.play.sound && node.verdict?.label === "brilliant") speaker.brilliant();
  };
  // Fishrod's answers wait for this, so it must not fail.
  judged = judged.then(judge).catch((error) => console.error(error));
}

// The same for the last move of either side, if that has not been done.
function judgeLast() {
  const { end } = study.playing;
  if (end.parent) judgeMove(end.parent);
  judgeMove(end);
}

// What the sign on a move says while playing: only what is worth a sign, and
// of Fishrod's moves only the brilliant ones. Its mistakes are the player's to
// find.
function labelInPlay(node) {
  const label = help.play.signs && node !== judging ? node.verdict?.label : null;
  if (!label || ["best", "excellent", "good"].includes(label)) return null;
  return label === "brilliant" || colorOf(node) === game.player ? label : null;
}

// The signs on the board while playing: on the last move of either side, as
// long as its piece is still there.
function signsInPlay() {
  const { end } = study.playing;
  return [end, end.parent].flatMap((node) => {
    const label = node?.move ? labelInPlay(node) : null;
    if (!label) return [];
    const square = toSquare(node.move);
    const isThere = game.position.board[square]?.[0] === colorOf(node);
    return isThere ? [{ square, sign: SIGNS[label], name: label }] : [];
  });
}

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// How long Fishrod takes at least to answer the move just made.
async function pauseForSigns(ms) {
  const { end } = study.playing;
  await Promise.all([wait(ms), Promise.race([judged, wait(JUDGING_MS)])]);
  if (view === "play" && labelInPlay(end)) await wait(SEEING_MS);
}

// Views

// Switches to another view. `open` opens the study if that is the one, by
// itself with the game being played, unless it is still open.
function showView(next, open = () => study.isOpen || study.open()) {
  onDoubt();
  $("status").textContent = "";
  if (view !== next) {
    reviewer.stop();
    rest();
  }
  if (next === "play") opened = null;
  if (next === "study" && !opened) orientations.study = orientations.play;
  view = next;
  document.documentElement.dataset.screen = next;
  for (const el of document.querySelectorAll("[data-view]")) el.hidden = !el.dataset.view.split(" ").includes(next);
  for (const name of ["play", "study", "games", "drill"]) {
    document.querySelector(`#view-${name}`).setAttribute("aria-pressed", String(name === next));
  }
  if (next === "study") open();
  else if (study.isOpen && next === "play") study.close();
  if (next === "drill") trainer.open();
  applyHelp();
  // The game may have gone on in the meantime.
  if (next === "play") judgeLast();
}

// The moves of a game of the library, with what is known about them.
function treeOf(record) {
  const tree = new MoveTree(record.fen);
  tree.follow(record.moves, record.san);
  if (record.review) unpackReview(tree, record.review);
  return tree;
}

// Opens a game of the library in the study, at move `ply` if that is given.
function openGame(record, ply = null) {
  opened = record;
  orientations.study = record.me ?? "w";
  const tree = treeOf(record);
  showView("study", () => study.open(tree, ply === null ? tree.end : tree.game[ply - 1 - tree.root.ply]));
}

function applyHelp() {
  const shown = currentHelp();
  const { bar, arrow, lines } = shown;
  document.documentElement.classList.toggle("with-bar", bar);
  $("bar").hidden = !bar;
  $("lines").hidden = !lines;
  for (const [name, button] of Object.entries(toggles)) button.setAttribute("aria-pressed", String(Boolean(shown[name])));
  study.look(lines ? LINES : bar || arrow ? 1 : 0);
  render();
}

// Reviewing

// Goes through the game being studied and judges every move. What comes of it
// is kept, unless the game is still going on.
async function startReview() {
  const { tree } = study;
  const record = subject();
  const isWhole = opened ? record.id !== null : game.isOver;
  const isDone = await reviewer.review(tree, record.me ?? "w");
  if (isDone && isWhole) tellAdded(await library.keepReview(record, tree, today()).catch(onStoreFailure));
}

function tellAdded(count) {
  renderTabs();
  if (count > 0) toast(count === 1 ? "Bir hatan Çalış'a eklendi." : `${count} hatan Çalış'a eklendi.`);
}

const unreviewed = () => library.list.filter(({ review, moves }) => !review && moves.length > 0);

// Goes through all games of the library that have not been reviewed, one after
// the other, for as long as the library is on the screen.
async function reviewAll() {
  let added = 0;
  for (let [record] = unreviewed(); record; [record] = unreviewed()) {
    const tree = treeOf(record);
    if (!(await reviewer.review(tree, record.me ?? "w"))) break;
    added += (await library.keepReview(record, tree, today()).catch(onStoreFailure)) ?? 0;
  }
  tellAdded(added);
  if (view === "games") render();
}

// The mistakes to go through: the player's own, or all if they were in
// neither side's place.
function mistakes() {
  const { me } = subject();
  return study.tree.game.filter((node) => isMistake(node) && (me === null || colorOf(node) === me));
}

// Goes to the next mistake, from the last one back to the first.
function goToMistake() {
  const all = mistakes();
  const next = all.find(({ ply }) => ply > study.at.ply) ?? all[0];
  if (next) study.go(next);
}

// Drawing

// What is on the board: a position, the color that may move in it, and the
// move that led there.
function onBoard() {
  if (view === "study") {
    const { at, shown } = study;
    const position = shown.position ?? game.position;
    const canMove = at === shown && position.legal.length > 0;
    return { position, movable: canMove ? position.turn : null, last: shown.move };
  }
  if (view === "drill" && trainer.position) {
    const { position, last, state, exercise } = trainer;
    return { position, movable: ["asking", "wrong"].includes(state) ? exercise.color : null, last };
  }
  const canMove = view === "play" && game.canMove;
  return { position: game.position, movable: canMove ? game.player : null, last: game.moves.at(-1) ?? null };
}

function render(moved = null) {
  const wasReviewed = summary !== null;
  summary = view === "study" ? summarize(study.tree) : null;
  if ((summary !== null) !== wasReviewed) {
    applyHelp();
    return;
  }
  const { position, movable, last } = onBoard();
  const { fen, board: pieces, legal, turn, check } = position;
  const checked = check ? pieces.indexOf(turn + "K") : null;
  board.show({ fen, pieces, legal, movable, last, checked, orientation: orientation(), moved });
  renderTabs();
  renderPlayers(pieces);
  if (view === "games") {
    renderGames();
  } else {
    $("more-games").hidden = $("review-all").hidden = true;
    shelfDrawn = null;
  }
  if (view === "drill") renderLesson();
  if (view === "play" || view === "study") renderMoves();
  renderReview();
  renderFindings();
}

function renderTabs() {
  const { length } = library.due(today());
  $("due").textContent = length;
  $("due").hidden = length === 0;
}

function renderPlayers(pieces) {
  const counts = { w: {}, b: {} };
  const material = { w: 0, b: 0 };
  for (const piece of pieces) {
    if (!piece) continue;
    const [color, type] = piece;
    counts[color][type] = (counts[color][type] ?? 0) + 1;
    material[color] += PIECE_VALUES[type];
  }
  const record = subject();
  const below = orientation();
  for (const [id, color] of [["player-bottom", below], ["player-top", opposite(below)]]) {
    const el = $(id);
    el.querySelector(".name").textContent = nameOf(record, color);
    el.querySelector(".tag").textContent = detailsOf(record, color);
    el.querySelector(".thinking").hidden = view !== "play" || color === game.player || !game.thinking;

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
    if (lead > 0) captured.append(element("span", "advantage", `+${lead}`));
  }
}

// The moves of the game, and what can be done about them.
function renderMoves() {
  const isStudy = view === "study";
  const { tree, at } = study;
  const playing = game.player === "w" ? "İlk hamle senin." : "İlk hamle Fishrod'un.";
  const labelOf = isStudy ? (node) => node.verdict?.label ?? null : labelInPlay;
  moveList.show(tree, at, { isOpen: isStudy, hint: isStudy ? "Tahtada bir hamle dene." : playing, labelOf });

  $("take-back").disabled = !game.canTakeBack;
  $("resign").disabled = !game.canResign || game.failure !== null;
  $("first").disabled = $("previous").disabled = at.parent === null;
  $("next").disabled = $("last").disabled = at.children.length === 0;
  $("remove").hidden = !isStudy || at.played;
  // In a variation its own button needs the room.
  $("copy-pgn").hidden = isStudy && !at.played;
  $("copy-pgn").disabled = subject().moves.length === 0;
}

// The review of the game, or the button that starts it.
function renderReview() {
  const { tree, at } = study;
  const { progress } = reviewer;
  const button = $("review");
  button.hidden = view !== "study" || (summary !== null && progress === null) || tree.game.length === 0;
  button.classList.toggle("working", progress !== null);
  button.style.setProperty("--progress", `${100 * (progress ?? 0)}%`);
  button.textContent = progress === null ? "Oyunu incele" : `İnceleniyor… %${Math.round(100 * progress)}`;
  button.title = progress === null ? "" : "Durdurmak için dokun";
  const next = $("next-mistake");
  next.hidden = view !== "study" || progress !== null || summary === null || mistakes().length === 0;
  next.textContent = subject().me === null ? "Sonraki hata" : "Sonraki hatam";

  $("summary").hidden = summary === null;
  if (summary) drawSummary($("summary"), summary, { w: nameOf(subject(), "w"), b: nameOf(subject(), "b") });
  const isDrawn = view === "study" && tree.game.some(({ checked }) => checked);
  $("graph").hidden = !isDrawn;
  if (isDrawn) graph.show(tree, at);
}

let shelfLength = SHELF;
// What the list was drawn from. It is only drawn again when that changes, so
// that it holds still under a finger.
let shelfDrawn = null;
function renderGames() {
  const { progress } = reviewer;
  const { length } = unreviewed();
  const button = $("review-all");
  button.hidden = length === 0;
  button.classList.toggle("working", progress !== null);
  button.style.setProperty("--progress", `${100 * (progress ?? 0)}%`);
  button.textContent = progress === null ? `İncelenmemiş oyunları incele (${length})` : `İnceleniyor… ${length} oyun kaldı`;
  button.title = progress === null ? "" : "Durdurmak için dokun";

  const drawn = `${library.changes}/${shelfLength}/${today()}`;
  if (drawn === shelfDrawn) return;
  shelfDrawn = drawn;
  const { list } = library;
  drawGames($("games"), list.slice(0, shelfLength), today(), {
    onOpen: (record) => openGame(record),
    onRemove: async (record) => {
      if (opened?.id === record.id) {
        opened = null;
        study.close();
      }
      await library.remove(record.id).catch(onStoreFailure);
      render();
    },
  });
  $("more-games").hidden = list.length <= shelfLength;
  $("export").disabled = list.length === 0;
}

function renderLesson() {
  const { exercise, state } = trainer;
  const isAsking = exercise !== null && ["asking", "wrong"].includes(state);
  const isDone = exercise !== null && ["solved", "shown"].includes(state);
  $("lesson-text").textContent = lessonText(trainer, library, today());
  $("lesson-text").classList.toggle("wrong", state === "wrong");
  $("hint").hidden = $("solution").hidden = !isAsking;
  $("hint").disabled = trainer.isHinted;
  $("next-exercise").hidden = !isDone;
  $("next-exercise").textContent = trainer.waiting.length > 0 ? "Sonraki" : "Bitir";
  $("show-game").hidden = !isDone || !library.games.has(exercise.game);
  // While there is something to work on, it is not the time for a summary.
  if (exercise) $("statistics").hidden = true;
  else drawStatistics($("statistics"), library.statistics());
}

// The engine has news many times a second at first; once per picture on the
// screen is enough. Its findings are only a part of the page, `draw` tells
// whether more has changed.
let due = null;
function drawSoon(draw = renderFindings) {
  if (due) {
    if (draw === render) due = render;
    return;
  }
  due = draw;
  requestAnimationFrame(() => {
    const now = due;
    due = null;
    now();
  });
}

// What the engine says about the position, and how things stand.
function renderFindings() {
  const { at } = study;
  const { position, checked } = at;
  const found = at.found ?? (checked?.score ? { lines: [checked] } : null);
  const { arrow, lines } = currentHelp();
  const isOver = position !== null && position.status !== "ongoing";
  if (isOver) evaluation = { ...finalScore(position), words: endText(position) };
  else if (found) evaluation = barOf(found.lines[0].score);
  drawBar($("bar"), evaluation, orientation());
  const known = isOver || !found ? [] : found.lines;
  lineList.show(lines && at.found ? known : [], at);
  renderMarks(arrow, known);

  // About a move that has been reviewed there is more to say than how the
  // position stands.
  const hasCard = view === "study" && drawCard($("card"), at, () => study.walk(at.parent, at.parent.checked, 1));
  $("card").hidden = !hasCard;
  $("headline").hidden = hasCard || view === "games";
  const text = { play: statusText, study: () => studyText(found), drill: drillText }[view]?.() ?? null;
  // Only when it changes, since screen readers read every change out.
  if (text !== null && $("status").textContent !== text) $("status").textContent = text;
  $("depth").hidden = known.length === 0 || !(view === "study" ? isHelping() : lines);
  if (known.length > 0) $("depth").textContent = `derinlik ${known[0].depth}`;
  const failure = currentFailure();
  $("retry").hidden = failure === null || failure.reason === "unsupported";
}

// The arrows and signs that are not the player's own.
function renderMarks(arrow, known) {
  if (view === "drill") {
    const { exercise, state, isHinted, last } = trainer;
    const best = exercise?.why.best.uci[0] ?? null;
    if (state === "shown") board.point(best, "better");
    const badges = [];
    if (state === "asking" && isHinted) badges.push({ square: fromSquare(best), sign: "?", name: "only" });
    if (state === "solved") badges.push({ square: toSquare(last), sign: SIGNS.best, name: "best" });
    board.badge(badges);
    return;
  }
  const { at, shown } = study;
  // While playing it is help for the player's own moves.
  const canPoint = arrow && (view === "study" || game.canMove);
  const next = canPoint ? known[0]?.uci[0] ?? null : null;
  if (view !== "study") {
    board.badge(view === "play" ? signsInPlay() : []);
    board.point(next);
    return;
  }
  const label = at === shown ? at.verdict?.label : null;
  board.badge(SIGNS[label] ? [{ square: toSquare(at.move), sign: SIGNS[label], name: label }] : []);
  if (label && isMistake(at)) board.point(arrow ? at.parent.checked.uci[0] : null, "better");
  else board.point(next);
}

const isHelping = () => Object.values(currentHelp()).some(Boolean);

const FAILURES = {
  load: "Motor indirilemedi. İnternet bağlantını kontrol edip yeniden dene.",
  unsupported: "Bu tarayıcı Fishrod'u çalıştıramıyor. Tarayıcını güncelleyip yeniden dene.",
};
const failureText = ({ reason }) => FAILURES[reason] ?? "Motor durdu. Oyunun duruyor; yeniden dene.";

// Why the current view cannot go on, if so.
function currentFailure() {
  if (view === "study") return study.failure ?? reviewer.failure;
  return view === "drill" ? trainer.failure : view === "play" ? game.failure : null;
}

// What to say about the game, or null to leave it at what was said last: the
// new position takes the engine a moment, which is not worth mentioning.
function statusText() {
  if (game.failure) return failureText(game.failure);
  if (game.isOver) return `${resultTexts().title} · ${game.result.code}`;
  if (game.thinking) return "Fishrod düşünüyor…";
  if (!game.settled) return loaded ? null : "Motor yükleniyor…";
  const answer = game.moves.length > 0 && game.isPlayersTurn ? `Fishrod: ${inTurkish(game.position.san.at(-1))}. ` : "";
  return `${answer}${game.position.check ? "Şah! " : ""}Sıra sende.`;
}

// The same about the position being studied.
function studyText(found) {
  const { at } = study;
  const failure = currentFailure();
  if (failure) return failureText(failure);
  if (!at.position) return null;
  if (at.position.status !== "ongoing") return endText(at.position);
  if (!isHelping()) return "Motor kapalı";
  return found ? verdict(found.lines[0].score) : null;
}

const drillText = () => (trainer.failure ? failureText(trainer.failure) : lessonTitle(trainer));

const DRAWS = {
  stalemate: ["Pat", "Sırası gelen taraf şah altında değil ama oynayacak hamlesi yok. Oyun berabere."],
  fifty: ["50 hamle kuralı", "Son 50 hamlede taş alınmadı, piyon oynanmadı. Oyun berabere."],
  repetition: ["Üç kez tekrar", "Aynı pozisyon üçüncü kez oluştu. Oyun berabere."],
  material: ["Yetersiz materyal", "İki tarafın da mat edecek kadar taşı kalmadı. Oyun berabere."],
};

// How a position has ended the game, in a few words.
function endText({ status, turn }) {
  if (status === "checkmate") return `Mat: ${COLOR_NAMES[opposite(turn)]} kazandı`;
  return `${DRAWS[status][0]}: berabere`;
}

// How the game against Fishrod ended.
function resultTexts() {
  const { reason, winner } = game.result;
  const youWon = winner === game.player;
  const texts = {
    ...DRAWS,
    resigned: ["Teslim oldun", "Fishrod kazandı."],
    checkmate: youWon ? ["Mat ettin", "Tebrikler, Fishrod'u yendin."] : ["Mat oldun", "Fishrod kazandı."],
  };
  const [title, text] = texts[reason];
  return { title, text };
}

// Saving: everything survives closing the page.

function save() {
  store(STORAGE_KEY, { ...game.save(), orientation: orientations.play, review: packReview(study.playing) });
}

function store(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Private browsing or full storage: it just will not be kept.
  }
}

function stored(key) {
  try {
    return JSON.parse(localStorage.getItem(key));
  } catch {
    return null;
  }
}

function resumeHelp() {
  const saved = stored(HELP_KEY);
  for (const [name, settings] of Object.entries(help)) {
    for (const part of Object.keys(settings)) {
      const value = saved?.[name]?.[part];
      if (typeof value === "boolean") settings[part] = value;
    }
  }
}

const onStoreFailure = (error) => console.warn("Library:", error);

// Keeps a game in the library.
function keep(record) {
  if (record.moves.length > 0) library.keep(record).catch(onStoreFailure);
}

async function resumeLibrary() {
  await library.load(await openStores(["games", "exercises"]));
  // The review of the game that is still on the board.
  const known = library.games.get(game.id);
  if (known?.review && known.moves.join() === game.moves.join()) unpackReview(study.playing, known.review);
  render();
}

// The names that the player has had in games from elsewhere.
function knownNames() {
  const names = stored(NAMES_KEY);
  return Array.isArray(names) ? names : [];
}

function addGames(games, player) {
  if (player) store(NAMES_KEY, [player, ...knownNames().filter((name) => name !== player)].slice(0, 5));
  for (const record of games) keep(record);
  toast(games.length === 1 ? "Oyun eklendi." : `${games.length} oyun eklendi.`);
  if (games.length === 1) openGame(games[0]);
  else showView("games");
}

// PGN

function pgnOf(record) {
  const name = (color) => {
    const isEngine = record.source === "fishrod" && color !== record.me;
    if (record.source === "pgn") return (color === "w" ? record.white : record.black) || "?";
    return isEngine ? `Fishrod (${levelOf(record.level).name})` : nameOf(record, color);
  };
  const tags = [
    ["Event", record.source === "fishrod" ? "Fishrod'a karşı" : "?"],
    ["Site", record.source === "fishrod" ? location.host || "Fishrod" : "?"],
    ["Date", pgnDate(record.date)],
    ["Round", "-"],
    ["White", name("w")],
    ["Black", name("b")],
    ["Result", record.result],
  ];
  for (const [tag, color] of [["WhiteElo", "w"], ["BlackElo", "b"]]) {
    if (record.ratings?.[color]) tags.push([tag, record.ratings[color]]);
  }
  if (record.fen) tags.push(["SetUp", "1"], ["FEN", record.fen]);
  return writePgn(tags, record.san, record.result, plyOf(record.fen ?? START_FEN));
}

async function copyPgn() {
  const text = pgnOf(subject());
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

// All games of the library as one file.
function exportGames() {
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([library.list.map(pgnOf).join("\n")], { type: "application/x-chess-pgn" }));
  link.download = "fishrod-oyunlarim.pgn";
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
}

// Dialogs and messages

function openNewGame() {
  const form = $("new-game-form");
  form.elements.color.value = game.player;
  form.elements.level.value = game.level;
  $("new-game-dialog").showModal();
}

function newGame(color, level) {
  if (!game.isOver && game.settled && game.moves.length >= WORTH_KEEPING) keep(played());
  const player = color === "random" ? (Math.random() < 0.5 ? "w" : "b") : color;
  orientations.play = player;
  showView("play");
  study.reset();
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

function flip() {
  const name = view === "study" ? "study" : "play";
  orientations[name] = opposite(orientations[name]);
  render();
  save();
}

function retry() {
  if (view === "play") game.retry();
  else if (view === "drill") trainer.retry();
  else if (reviewer.failure) startReview();
  else study.retry();
}

function bind() {
  const onClick = (id, action) => document.getElementById(id).addEventListener("click", action);
  onClick("new-game", openNewGame);
  onClick("new-game-top", openNewGame);
  onClick("take-back", () => game.takeBack());
  onClick("resign", onResign);
  onClick("retry", retry);
  onClick("copy-pgn", copyPgn);
  onClick("flip", flip);
  onClick("flip-study", flip);
  onClick("view-play", () => showView("play"));
  onClick("view-study", () => showView("study"));
  onClick("view-games", () => showView("games"));
  onClick("view-drill", () => showView("drill"));

  for (const [name, button] of Object.entries(toggles)) {
    button.addEventListener("click", () => {
      const shown = currentHelp();
      shown[name] = !shown[name];
      store(HELP_KEY, help);
      applyHelp();
      if (name === "signs") judgeLast();
      if (name === "sound" && shown.sound) {
        speaker.unlock();
        speaker.brilliant();
      }
    });
  }
  for (const type of Speaker.EVENTS) {
    document.addEventListener(type, () => help.play.sound && speaker.unlock(), { capture: true });
  }
  onClick("first", () => study.first());
  onClick("previous", () => study.previous());
  onClick("next", () => study.next());
  onClick("last", () => study.last());
  onClick("remove", () => study.remove());
  onClick("review", () => {
    if (reviewer.progress === null) {
      startReview();
    } else {
      reviewer.stop();
      onReviewChange();
    }
  });
  onClick("next-mistake", goToMistake);

  onClick("review-all", () => {
    if (reviewer.progress === null) {
      reviewAll();
    } else {
      reviewer.stop();
      onReviewChange();
    }
  });
  onClick("import", () => importer.open());
  onClick("export", exportGames);
  onClick("more-games", () => {
    shelfLength += SHELF;
    render();
  });

  onClick("hint", () => trainer.hint());
  onClick("solution", () => trainer.reveal());
  onClick("next-exercise", () => trainer.next());
  onClick("show-game", () => {
    const { game: id, ply } = trainer.exercise;
    openGame(library.games.get(id), ply);
  });

  document.addEventListener("keydown", onKeyDown);
  // As on the board, a click leaves the focus alone: with it, the arrow keys
  // would draw a frame around whatever was clicked last.
  document.querySelector(".panel").addEventListener("mousedown", (event) => {
    if (event.target.closest("button")) event.preventDefault();
  });
  document.addEventListener("visibilitychange", rest);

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
    if (value === "review") {
      opened = null;
      showView("study", () => study.open());
      startReview();
    }
    // Once this dialog has closed.
    if (value === "new") setTimeout(openNewGame);
  });
}

// The arrow keys leaf through the study, unless they are used elsewhere.
const STEPS = { ArrowLeft: "previous", ArrowRight: "next", Home: "first", End: "last" };
function onKeyDown(event) {
  const step = STEPS[event.key];
  if (!step || view !== "study" || event.altKey || event.ctrlKey || event.metaKey) return;
  if (event.target.closest?.("[role=grid], dialog")) return;
  event.preventDefault();
  study[step]();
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
const last = stored(STORAGE_KEY);
orientations.play = last?.orientation === "b" ? "b" : "w";
resumeHelp();
game.resume(last);
if (last?.review) unpackReview(study.playing, last.review, game.player);
showView("play");
resumeLibrary().catch(onStoreFailure);
keepOffline().catch((error) => console.warn("Service worker:", error));
