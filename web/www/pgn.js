// Writing games in PGN, the common file format for chess games.

const LINE_LENGTH = 80;

// The PGN of a game: `tags` as [name, value] pairs, the moves in algebraic
// notation, and the result ("1-0", "0-1", "1/2-1/2" or "*" for none yet).
// `ply` is how many moves had been made before the first of them.
export function writePgn(tags, san, result, ply = 0) {
  const words = [];
  san.forEach((move, i) => {
    const number = Math.floor((ply + i) / 2) + 1;
    if ((ply + i) % 2 === 0) words.push(`${number}.`);
    else if (i === 0) words.push(`${number}...`);
    words.push(move);
  });
  words.push(result);

  const lines = [];
  let line = "";
  for (const word of words) {
    if (line && line.length + word.length + 1 > LINE_LENGTH) {
      lines.push(line);
      line = word;
    } else {
      line = line ? `${line} ${word}` : word;
    }
  }
  lines.push(line);
  const quoted = (value) => value.replace(/[\\"]/g, "\\$&");
  const head = tags.map(([name, value]) => `[${name} "${quoted(value)}"]`);
  return `${head.join("\n")}\n\n${lines.join("\n")}\n`;
}

// The date of a game (YYYY-MM-DD, or null if unknown) as PGN writes it.
export const pgnDate = (date) => (date ? date.replaceAll("-", ".") : "????.??.??");

// Reads the engine's answer to `pgn` (see web/src/lib.rs): the games of a file,
// each { result, tags, fen, moves, san, problem }. `tags` is a Map, `fen` null
// for the usual start, and `problem` says why a game could not be read to its
// end, or is null.
export function readGames(answer) {
  const games = [];
  for (const line of answer.split("\n").filter(Boolean)) {
    const [name, ...words] = line.split(" ");
    const rest = words.join(" ");
    const game = games.at(-1);
    if (name === "game") games.push({ result: rest, tags: new Map(), fen: null, moves: [], san: [], problem: null });
    else if (name === "tag") game.tags.set(words[0], words.slice(1).join(" "));
    else if (name === "moves" || name === "san") game[name] = words.filter(Boolean);
    else game[name] = rest;
  }
  return games;
}

// The day of a game as its tags tell it, as YYYY-MM-DD, or null.
export function dateOf(tags) {
  const date = (tags.get("UTCDate") ?? tags.get("Date") ?? "").replaceAll(".", "-");
  return /^\d{4}-\d{2}-\d{2}$/.test(date) ? date : null;
}
