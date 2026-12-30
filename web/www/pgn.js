// Writing games in PGN, the common file format for chess games.

const LINE_LENGTH = 80;

// The PGN of a game: `tags` as [name, value] pairs, the moves in algebraic
// notation, and the result ("1-0", "0-1", "1/2-1/2" or "*" for none yet).
export function writePgn(tags, san, result) {
  const words = [];
  san.forEach((move, i) => {
    if (i % 2 === 0) words.push(`${i / 2 + 1}.`);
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
