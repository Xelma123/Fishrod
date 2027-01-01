// Checks the WebAssembly engine from Node, through the same loader the page
// uses. Build it first with tools/build-web.sh, then: node web/test.mjs
//
// Given the node count of the native `fishrod bench`, it also checks that
// the WebAssembly build searches exactly the same: node web/test.mjs 3604702

import { readFile } from "node:fs/promises";
import { loadEngine } from "./www/fishrod.js";
import { Reviewer, summarize } from "./www/review.js";
import { MoveTree } from "./www/tree.js";
import { verdictText } from "./www/words.js";

const engine = await loadEngine(await readFile(new URL("./www/fishrod.wasm", import.meta.url)));
let failures = 0;

function check(name, answer, ok) {
  console.log(`${ok ? "ok  " : "FAIL"} ${name}: ${answer.replaceAll("\n", " | ")}`);
  if (!ok) failures++;
}

const start = engine.command("state");
check("start", start, start.includes("turn w") && start.includes("status ongoing"));
const mate = engine.command("state f2f3 e7e5 g2g4 d8h4");
check("checkmate", mate, mate.includes("status checkmate") && mate.endsWith("san f3 e5 g4 Qh4#"));
const illegal = engine.command("state e2e5");
check("illegal move", illegal, illegal.startsWith("error "));

const reply = engine.command("play 1000 10 0 42 e2e4");
const legal = engine.command("state e2e4").split("\n")[3].split(" ").slice(1);
check("reply to 1.e4", reply, legal.includes(reply.split(" ")[1]));
const mateInOne = engine.command("play 300 10 0 7 f2f3 e7e5 g2g4");
check("mate in one", mateInOne, mateInOne.startsWith("bestmove d8h4 "));
check("new game", engine.command("newgame"), engine.command("newgame") === "ok");
const told = [];
const analysis = engine.command("analyse 2 50000 0 e2e4 e7e5", (line) => told.push(line));
check(
  "analysis, told as it goes",
  `${told.length} lines, then ${analysis}`,
  told.length > 10 && told[0].startsWith("line 1 depth 1 score cp ") && analysis.split("\n").every((line) => told.includes(line))
);
const elsewhere = engine.command("analyse 1 5000 0 fen 6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1");
check("analysis from a FEN", elsewhere, elsewhere.includes(" score mate 1 ") && elsewhere.endsWith("pv a1a8 san Ra8#"));
const file = engine.command('pgn [White "Ayşe"]\n\n1. e4 {!} e5 2. Nf3 1-0');
check("a PGN file", file, file === "game 1-0\ntag White Ayşe\nmoves e2e4 e7e5 g1f3\nsan e4 e5 Nf3\n");
const many = engine.command(`pgn ${"1. d4 d5 {a comment to make this long} *\n".repeat(20_000)}`);
check("a large PGN file", `${many.length} characters`, many.split("game *").length === 20_001);

// The page's review of a game with a well-known mistake.
const tree = new MoveTree();
const san = "e4 e5 Nf3 Nf6 Nxe5 Nxe4 Qe2 Nf6 Nc6+".split(" ");
tree.follow("e2e4 e7e5 g1f3 g8f6 f3e5 f6e4 d1e2 e4f6 e5c6".split(" "), san);
const reviewer = new Reviewer({ ask: async (command) => engine.command(command), restart() {} }, () => {});
await reviewer.review(tree);
const { title, text } = verdictText(tree.game[7]);
check(
  "review of a game",
  `${reviewer.failure ?? `${title}: ${text}`}`,
  title === "Büyük hata" && text === "Ac6+ açarak şah: şah kaçarken d8'deki vezir alınıyor." && summarize(tree).w.accuracy > 90
);

// Morphy's knight sacrifice in the opera, and his queen's.
const opera = new MoveTree();
const moves = "e2e4 e7e5 g1f3 d7d6 d2d4 c8g4 d4e5 g4f3 d1f3 d6e5 f1c4 g8f6 f3b3 d8e7 b1c3 c7c6 c1g5 b7b5 c3b5 c6b5 c4b5 b8d7 e1c1 a8d8 d1d7 d8d7 h1d1 e7e6 b5d7 f6d7 b3b8 d7b8 d1d8".split(" ");
opera.follow(moves, engine.command(`state ${moves.join(" ")}`).split("\nsan ")[1].split(" "));
await reviewer.review(opera);
const brilliant = opera.game.filter(({ verdict }) => verdict.label === "brilliant").map(({ san }) => san);
check("brilliant moves", brilliant.join(" "), brilliant.join(" ") === "Nxb5 Qb8+");

const bench = engine.command("bench");
const expected = process.argv[2];
// An empty argument means that the native bench failed.
if (expected !== undefined) check("native bench count", expected, /^\d+$/.test(expected));
check(
  expected ? `bench equals the native ${expected}` : "bench",
  bench,
  expected ? bench.startsWith(`${expected} nodes `) : /^\d+ nodes \d+ nps$/.test(bench)
);

process.exit(failures === 0 ? 0 : 1);
