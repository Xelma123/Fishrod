// What the engine's scores mean. A score is white's view: { cp } in
// centipawns, or { mate } in moves, below zero if black mates.

// How quickly an advantage turns into winning chances. Between engines it is
// about 200 centipawns; people let more of it slip.
const SCALE = 270;

// White's chances from 0 to 100, a draw counting half.
export function whiteChances({ cp, mate }) {
  if (mate !== undefined) return mate > 0 ? 100 : 0;
  return 100 / (1 + Math.exp(-cp / SCALE));
}

// The score as text: "+0,35", "−1,20", "M3" for a mate in three, "−M3" for
// black's. With `digits` 1 it is shorter.
export function scoreText({ cp, mate }, digits = 2) {
  if (mate !== undefined) return `${mate < 0 ? "−" : ""}M${Math.abs(mate)}`;
  const pawns = (Math.abs(cp) / 100).toFixed(digits).replace(".", ",");
  if (Number(pawns.replace(",", ".")) === 0) return pawns;
  return (cp > 0 ? "+" : "−") + pawns;
}

// What a finished game is worth: its score as chances and as text. `status` is
// the engine's word for how it ended (see `parseState`), `turn` the side to
// move.
export function finalScore({ status, turn }) {
  if (status !== "checkmate") return { chances: 50, text: "½" };
  return turn === "w" ? { chances: 0, text: "0-1" } : { chances: 100, text: "1-0" };
}

// From how many centipawns on a side is said to be better, and how.
const VERDICTS = [
  [400, "kazanıyor"],
  [200, "çok üstün"],
  [90, "üstün"],
  [30, "biraz önde"],
];

// The score in words.
export function verdict({ cp, mate }) {
  const side = (mate ?? cp) > 0 ? "Beyaz" : "Siyah";
  if (mate !== undefined) return `${side} ${Math.abs(mate)} hamlede mat ediyor`;
  const found = VERDICTS.find(([least]) => Math.abs(cp) >= least);
  return found ? `${side} ${found[1]}` : "Konum dengede";
}
