// Checks the WebAssembly engine from Node, through the same loader the page
// uses. Build it first with tools/build-web.sh, then: node web/test.mjs
//
// Given the node count of the native `fishrod bench`, it also checks that
// the WebAssembly build searches exactly the same: node web/test.mjs 3591886

import { readFile } from "node:fs/promises";
import { loadEngine } from "./www/fishrod.js";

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
