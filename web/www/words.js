// Puts into words what the engine has found out about a move (see review.js).
// Nothing here says "you" or "the opponent": whoever made the mistake, the
// sentences stay true.

import { inTurkish } from "./chess.js";

const PIECES = { K: "şah", Q: "vezir", R: "kale", B: "fil", N: "at", P: "piyon" };
// The same as an object of the sentence.
const PIECES_TAKEN = { K: "şahı", Q: "veziri", R: "kaleyi", B: "fili", N: "atı", P: "piyonu" };
// "On" a square, by how its number is pronounced.
const ON = { 1: "de", 2: "de", 3: "te", 4: "te", 5: "te", 6: "da", 7: "de", 8: "de" };

const capitalized = (text) => text[0].toLocaleUpperCase("tr") + text.slice(1);
const on = (square) => `${square}'${ON[square[1]]}`;
const pieceOf = (man) => PIECES[man[0]];
// "d5'teki at"
const located = (man) => `${on(man.slice(1))}ki ${pieceOf(man)}`;
const listed = (words) => (words.length > 1 ? `${words.slice(0, -1).join(", ")} ve ${words.at(-1)}` : words[0]);

export const LABEL_NAMES = {
  brilliant: "Dahice hamle",
  only: "Tek doğru hamle",
  best: "En iyi hamle",
  excellent: "Mükemmel",
  good: "İyi",
  inaccuracy: "İsabetsiz",
  mistake: "Hata",
  blunder: "Büyük hata",
};

// The first moves of a line: `count` of them, but not so many that nobody
// follows.
const moves = (san, count) => san.slice(0, Math.min(count, 7)).map(inTurkish).join(" ");

const material = (pawns) => (pawns === 1 ? "bir piyon" : `${pawns} piyon değerinde materyal`);

// How a tactic works; `san` is the line that it begins. Null for longer
// combinations, which have no name.
function tacticText({ name, men }, cause, san, plies) {
  const move = inTurkish(san[0]);
  const victim = men.at(-1);
  switch (name) {
    case "capture":
      if (cause === "moved") return `${capitalized(pieceOf(victim))} ${on(victim.slice(1))} alınabiliyor: ${move}.`;
      if (cause === "ignored") return `${located(victim)} zaten tehdit altındaydı: ${move} ile alınıyor.`;
      if (cause === "uncovered") return `Bu hamleden sonra ${located(victim)} korumasız: ${move}.`;
      return `${located(victim)} alınabiliyor: ${move}.`;
    case "fork":
      return `${move} çatal: ${listed(men.slice(1).map(pieceOf))} aynı anda saldırı altında.`;
    case "skewer":
      return `${move} şiş: öndeki ${pieceOf(men[0])} çekilince arkadaki ${pieceOf(victim)} alınıyor.`;
    case "pin":
      return `${located(victim)} açmazda, kaçamıyor: ${move}.`;
    case "discovery":
      return `${move} arkadaki ${pieceOf(men[0])} için yolu açıyor, ${located(victim)} alınıyor.`;
    case "discovered-check":
      return `${move} açarak şah: şah kaçarken ${located(victim)} alınıyor.`;
    case "defender":
      return `${move} koruyan ${PIECES_TAKEN[men[0][0]]} alıyor, sonra ${located(victim)} gidiyor.`;
    case "trapped":
      return `${located(victim)} ${victim[0] === "P" ? "korunamıyor" : "kapana kısılıyor"}: ${move}.`;
    case "promotion":
      return `Piyon durdurulamıyor, ${on(victim)} terfi ediyor: ${moves(san, plies)}.`;
    default:
      return null;
  }
}

const MATES = {
  "back-rank": " Koridor matı: şah kendi taşlarının arkasında sıkışıyor.",
  smothered: " Boğmaca mat: şahın bütün kaçış karelerini kendi taşları kapatıyor.",
};

function mateText(moveCount, { name }, san, verb) {
  const when = moveCount === 1 ? "Tek hamlede" : `${moveCount} hamlede`;
  return `${when} mat ${verb}: ${moves(san, 2 * moveCount - 1)}.${MATES[name] ?? ""}`;
}

const ENDINGS = {
  stalemate: "Pat: oyun berabere bitti.",
  repetition: "Aynı konum üçüncü kez oluştu: oyun berabere bitti.",
  fifty: "50 hamle kuralıyla oyun berabere bitti.",
  material: "Mat edecek taş kalmadı: oyun berabere bitti.",
};

// Neither mate nor material: what became of the chances of the side that
// moved, in percent before and after. The line that follows may still cost
// some `pawns`, but not because of this move.
function quietText(before, after, pawns, san) {
  const change = () => {
    if (before >= 60) {
      if (after < 40) return "üstünlük karşı tarafa geçiyor";
      return after < 60 ? "üstünlük elden gidiyor" : "üstünlük azalıyor";
    }
    if (before < 40) return "konum daha da kötüleşiyor";
    return after < 50 ? "karşı taraf öne geçiyor" : "küçük üstünlük eriyor";
  };
  const text = pawns > 0 ? capitalized(change()) : `Taş kaybı yok, ama ${change()}`;
  return `${text}.${san.length > 0 ? ` Beklenen devam: ${moves(san, 3)}.` : ""}`;
}

// Why a move was a mistake.
export function reasonText({ best, played, reason, details, tactic, cause }, before, after) {
  const reply = played.san.slice(1);
  switch (reason) {
    case "mated":
      return mateText(details[0], tactic, reply, "geliyor");
    case "misses-mate":
      return mateText(details[0], tactic, best.san, "vardı");
    case "loses": {
      const [pawns, plies] = details;
      const text = tacticText(tactic, cause, reply, plies);
      return text ?? `Devamında ${material(pawns)} kaybediliyor: ${moves(reply, Math.max(plies, 3))}.`;
    }
    case "misses": {
      const [pawns, plies] = details;
      const text = tacticText(tactic, cause, best.san, plies);
      return `Kaçan fırsat: ${text ?? `${moves(best.san, Math.max(plies, 3))} devamı ${material(pawns)} kazandırıyordu.`}`;
    }
    case "ends":
      return ENDINGS[details[0]];
    default:
      return quietText(before, after, details[0], reply);
  }
}

// What to say about a move that has been reviewed: { title, text, better }.
// `better` is the move that should have been played, if another one.
export function verdictText(node) {
  const { verdict, why, parent, checked } = node;
  const best = parent.checked.san[0];
  const title = LABEL_NAMES[verdict.label];
  if (verdict.label === "brilliant") {
    const next = checked.san.length > 0 ? ` Beklenen devam: ${moves(checked.san, 3)}.` : "";
    return { title, text: `Taş feda ediyor ve feda doğru.${next}`, better: null };
  }
  if (verdict.label === "only") return { title, text: "Diğer bütün hamleler çok daha kötüydü.", better: null };
  if (verdict.label === "best") return { title, text: "Fishrod da bunu oynardı.", better: null };
  if (verdict.label === "excellent") return { title, text: "En iyi hamleyle neredeyse aynı değerde.", better: best };
  if (verdict.label === "good" || !why) return { title, text: "En iyi hamleden biraz geride.", better: best };
  const ours = (chances) => (node.ply % 2 === 1 ? chances : 100 - chances);
  return { title, text: reasonText(why, ours(parent.checked.chances), ours(checked.chances)), better: best };
}

// The kinds of mistakes (see `kindOf` in library.js), each with a piece of
// advice.
export const KINDS = {
  "mate-allowed": ["Matı görmeme", "Hamle yapmadan önce karşı tarafın bütün şah çekişlerine bak."],
  "mate-missed": ["Matı kaçırma", "Karşı şah sıkıştığında önce şah çekişlerini tek tek dene: mat çoğu zaman bir şahla başlar."],
  moved: ["Taşı tehlikeye sürme", "Taşı bırakmadan önce gideceği kareye hangi taşların baktığını say."],
  ignored: ["Tehdidi görmeme", "Her karşı hamleden sonra kendine sor: bu hamle neyi tehdit ediyor?"],
  uncovered: ["Korumayı bırakma", "Bir taşı oynatmadan önce şu an neyi koruduğuna bak."],
  fork: ["Çatala düşme", "Şahınla vezirin aynı renkte karelerdeyse at çatalı mümkündür; oraya gidebilecek atlara dikkat et."],
  tactic: ["Taktiği görmeme", "Korumasız ya da açmazda duran taşlar taktiklerin hedefidir; onları önceden topla."],
  "capture-missed": ["Bedava taşı kaçırma", "Her hamlede önce alabileceğin taşlara bak: korumasız olan var mı?"],
  "tactic-missed": ["Taktik fırsatını kaçırma", "İki hedefe birden saldıran hamleleri ara: çatal, açmaz ve açarak saldırı böyle doğar."],
  draw: ["Kazancı berabereye bırakma", "Kazanırken karşı tarafa oynayacak bir hamle bırak: pat en sık vezirle olur."],
  position: ["Konum hatası", "Tehdit yoksa en kötü duran taşını bul ve onu daha iyi bir kareye götür."],
};
