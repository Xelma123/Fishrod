// The engine's strength setting (UCI_Elo) for each level; 0 is full strength.
// The settings are engine ratings, measured against Stockfish's
// strength-limited mode; how strong they feel to people is still to be seen.

export const LEVELS = [
  { id: "beginner", name: "Başlangıç", elo: 600, text: "Satrancı yeni öğrenenler için. Sık sık taş kaybeder." },
  { id: "easy", name: "Kolay", elo: 1000, text: "Tek hamlelik tehditleri görür, ötesini pek göremez." },
  { id: "medium", name: "Orta", elo: 1400, text: "Dikkatli oynar; zaman zaman hata yapar." },
  { id: "hard", name: "Zor", elo: 1800, text: "Güçlü bir rakip; nadiren hata yapar." },
  { id: "max", name: "Tam güç", elo: 0, text: "Motorun bütün gücü." },
];

export const DEFAULT_LEVEL = "medium";

export const levelOf = (id) => LEVELS.find((level) => level.id === id) ?? levelOf(DEFAULT_LEVEL);
