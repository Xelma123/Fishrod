//! Magic bitboards: fast attack lookups for bishops and rooks.
//!
//! A slider's attacks depend only on the pieces standing on its rays. The last
//! square of a ray never matters, since nothing lies behind it to block, so
//! each square gets a mask of the "relevant" squares: its rays without their
//! ends. Each arrangement of pieces on those squares becomes a table index
//! with one multiplication and one shift:
//!
//! ```text
//! index = ((occupied & mask) * magic) >> (64 - squares in mask)
//! ```
//!
//! The multiplication gathers the scattered mask bits into the top bits of the
//! product. A good `magic` turns this into a perfect hash: two arrangements may
//! share an index only when they produce the same attacks. All squares share
//! one table, each from its own offset.
//!
//! Such numbers are found by trial: draw a random candidate, fill the table,
//! and start over at the first entry that conflicts. That takes a tenth of a
//! second, too long for a web page that restarts the engine to stop it. So the
//! numbers found stand below; the search for them lives on in the tests, which
//! make sure that it still finds these very numbers.

use std::sync::LazyLock;

use crate::types::{Bitboard, Square};

/// Ray directions as (file step, rank step).
type Directions = [(i8, i8); 4];

const BISHOP_DIRECTIONS: Directions = [(1, 1), (1, -1), (-1, -1), (-1, 1)];
const ROOK_DIRECTIONS: Directions = [(0, 1), (1, 0), (0, -1), (-1, 0)];

/// The magic number for a bishop on each square, from a1 to h8.
#[rustfmt::skip]
const BISHOP_MAGICS: [u64; 64] = [
    0x0020_1216_0208_7600, 0x0310_1006_0051_c044, 0x8010_8102_0020_1001, 0x6010_8902_0022_3042,
    0x0604_10c4_0104_1002, 0x0406_0110_0841_1200, 0x0006_1201_4440_0e00, 0x0186_0602_0101_8800,
    0x8004_0910_0408_3040, 0x4010_2002_0401_0030, 0x2000_2105_0922_0080, 0x0400_6424_0080_881d,
    0x0000_9b10_4080_c022, 0x4214_0101_0840_0202, 0x1090_0444_1004_1100, 0x0000_0089_4110_1028,
    0x6008_01a0_0830_0080, 0x3503_1190_1041_1100, 0x00a2_232c_0404_0088, 0x8008_0024_0324_6000,
    0x20c4_0063_80e0_0800, 0x9101_0042_0101_4100, 0x4004_8300_4818_5810, 0x0820_2c40_8088_0800,
    0x4328_8822_c05a_0800, 0x6002_1100_0210_0202, 0x0010_4814_0408_0010, 0x0004_2008_0401_0004,
    0x0960_8400_0080_6000, 0x0030_0042_2080_5000, 0x2414_0090_024a_1002, 0x2000_8080_0202_0098,
    0x0110_0c20_010d_0808, 0x004c_4304_0020_140c, 0x0004_0444_4808_0200, 0x0800_8200_8108_0180,
    0x0230_0200_8000_1004, 0x9920_0048_8011_0080, 0x82d8_0080_8284_0200, 0x9008_0200_8088_4058,
    0x0088_0208_1406_2088, 0x04a4_0425_0800_0c80, 0x0822_0206_0201_8102, 0x0080_0060_1104_3800,
    0x8c04_1002_0080_8810, 0x2020_0410_0448_0080, 0x081a_4808_0d02_2081, 0x0042_0202_0214_1024,
    0x028a_00d0_0470_0002, 0x2007_4100_9010_8000, 0x0020_805a_0804_0040, 0x0904_0048_8404_0000,
    0x0004_4060_0344_0000, 0x0048_0830_0302_0800, 0x0024_0408_1801_0013, 0x000d_0800_8302_0218,
    0x0003_0101_3003_0400, 0x8008_0082_1801_0444, 0x0061_0312_0100_8800, 0x1006_002c_2822_8804,
    0x0018_0040_0411_4402, 0x0042_0008_1130_2080, 0x0810_2004_0408_02d0, 0x0012_3014_0480_9200,
];

/// The magic number for a rook on each square.
#[rustfmt::skip]
const ROOK_MAGICS: [u64; 64] = [
    0x3580_0221_8010_4000, 0x2280_1020_0484_c001, 0x4100_1040_2000_0900, 0x0280_0418_0080_1000,
    0x0200_0a00_2010_4804, 0x0a00_4310_0c02_0018, 0x0200_0a00_6804_0085, 0x0200_0702_0046_2084,
    0x0008_8000_8040_0520, 0x0405_4000_d000_2000, 0x6031_0011_0060_0040, 0x1901_0019_0010_00a3,
    0x1809_0011_0004_4802, 0x0000_8080_0400_0200, 0x1002_0005_0600_3418, 0x0811_0002_0048_8100,
    0x000c_8c80_0a20_4000, 0x0100_4240_1000_2000, 0x9004_1100_4100_2000, 0x000e_2100_3000_a900,
    0x0005_0100_10a4_0800, 0x8001_0100_0218_1400, 0x4000_0400_0102_0810, 0x0004_0200_0121_4084,
    0x0040_0040_800b_e686, 0x4809_8501_0020_4000, 0xaa00_41a2_0010_8201, 0x1000_9202_0008_4122,
    0x1026_0800_8004_0080, 0x0282_0002_0008_8410, 0x0000_0804_0002_0390, 0x8000_4042_0001_0084,
    0x0802_2040_0080_0090, 0x4020_00a0_4040_1008, 0x8000_88a0_0280_1000, 0x0050_0108_0080_1081,
    0x0040_8018_0080_0400, 0x0440_0200_8080_0c00, 0x0200_0210_0400_0108, 0x0000_1120_4200_048c,
    0x0480_4000_2482_8000, 0x0810_0040_2000_4000, 0x208a_6200_4082_0030, 0x0000_2100_1001_0008,
    0x0400_4400_0800_8080, 0x8012_0088_3012_0004, 0x0040_0201_481c_0010, 0x8081_1185_0442_0004,
    0x0001_0280_0048_3100, 0x0120_0040_0020_8080, 0x0022_0882_4010_2200, 0x0000_a800_1000_8080,
    0x8020_2508_0100_1100, 0x0005_000a_a400_0900, 0x0080_8009_005a_0080, 0x1393_0004_4220_8100,
    0xc090_29d0_8001_0041, 0x0002_8040_0107_2091, 0x0804_2000_6903_1141, 0x0000_1240_1600_2126,
    0x9109_0030_0a84_1801, 0x4002_0008_0410_091a, 0x1008_0081_0208_1064, 0x0002_4104_0188_4022,
];

/// Bishop and rook attack tables, built the first time they are used.
pub(super) static SLIDERS: LazyLock<SliderAttacks> = LazyLock::new(SliderAttacks::new);

/// Where to find one square's attack sets in the shared table.
#[derive(Clone, Copy, Debug)]
struct Magic {
    /// The squares whose occupancy changes the attacks.
    mask: Bitboard,
    magic: u64,
    /// 64 minus the number of squares in `mask`: keeps only the top bits of the product.
    shift: u32,
    /// Where this square's entries start in the shared table.
    offset: usize,
}

impl Magic {
    /// Appends the entries of a slider on `sq` to `table`, placed by `magic`.
    fn fill(sq: Square, directions: &Directions, magic: u64, table: &mut Vec<Bitboard>) -> Magic {
        let mask = relevant_mask(sq, directions);
        let entry = Magic {
            mask,
            magic,
            shift: 64 - mask.popcount(),
            offset: table.len(),
        };
        let arrangements = subsets(mask);
        table.resize(table.len() + arrangements.len(), Bitboard::EMPTY);
        for occupied in arrangements {
            table[entry.index(occupied)] = sliding_attacks(sq, occupied, directions);
        }
        entry
    }

    /// Table index of the attack set for the given occupied squares.
    fn index(&self, occupied: Bitboard) -> usize {
        let relevant = (occupied & self.mask).0;
        self.offset + (relevant.wrapping_mul(self.magic) >> self.shift) as usize
    }
}

/// Attack tables for bishops and rooks.
pub(super) struct SliderAttacks {
    bishop: [Magic; 64],
    rook: [Magic; 64],
    /// Attack sets for every square and every arrangement of its relevant squares.
    table: Vec<Bitboard>,
}

impl SliderAttacks {
    fn new() -> SliderAttacks {
        let mut table = Vec::new();
        let mut fill = |directions: &Directions, magics: &[u64; 64]| {
            std::array::from_fn(|index| {
                let sq = Square::new(index as u8);
                Magic::fill(sq, directions, magics[index], &mut table)
            })
        };
        let bishop = fill(&BISHOP_DIRECTIONS, &BISHOP_MAGICS);
        let rook = fill(&ROOK_DIRECTIONS, &ROOK_MAGICS);
        SliderAttacks {
            bishop,
            rook,
            table,
        }
    }

    /// Squares a bishop on `sq` attacks, given the occupied squares.
    pub(super) fn bishop(&self, sq: Square, occupied: Bitboard) -> Bitboard {
        self.table[self.bishop[sq.index()].index(occupied)]
    }

    /// Squares a rook on `sq` attacks, given the occupied squares.
    pub(super) fn rook(&self, sq: Square, occupied: Bitboard) -> Bitboard {
        self.table[self.rook[sq.index()].index(occupied)]
    }
}

/// The squares whose occupancy changes the attacks of a slider on `sq`: every
/// ray square except the last one before the edge.
fn relevant_mask(sq: Square, directions: &Directions) -> Bitboard {
    let mut mask = Bitboard::EMPTY;
    for &(file_step, rank_step) in directions {
        let mut current = sq;
        while let Some(next) = current.offset(file_step, rank_step) {
            if next.offset(file_step, rank_step).is_some() {
                mask = mask.with(next);
            }
            current = next;
        }
    }
    mask
}

/// Attacks of a slider on `sq`, found by walking each ray until it leaves the
/// board or reaches an occupied square, which is included. Slow but plainly
/// correct: the tables are built from it and tested against it.
fn sliding_attacks(sq: Square, occupied: Bitboard, directions: &Directions) -> Bitboard {
    let mut attacks = Bitboard::EMPTY;
    for &(file_step, rank_step) in directions {
        let mut current = sq;
        while let Some(next) = current.offset(file_step, rank_step) {
            attacks = attacks.with(next);
            if occupied.contains(next) {
                break;
            }
            current = next;
        }
    }
    attacks
}

/// Every subset of `mask`, starting with the empty set.
fn subsets(mask: Bitboard) -> Vec<Bitboard> {
    let mut all = Vec::with_capacity(1 << mask.popcount());
    let mut subset = Bitboard::EMPTY;
    loop {
        all.push(subset);
        // Subtracting the mask and keeping only the mask bits steps to the next
        // subset, as if the mask bits were the digits of a binary counter.
        subset = Bitboard(subset.0.wrapping_sub(mask.0) & mask.0);
        if subset.is_empty() {
            return all;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// Seed of the search for magic numbers: the bytes of "fishrod!".
    const SEED: u64 = 0x6669_7368_726F_6421;

    /// Draws numbers until one suits a slider on `sq`.
    fn find_magic(sq: Square, directions: &Directions, rng: &mut Rng) -> u64 {
        let mask = relevant_mask(sq, directions);
        let attacks: Vec<(Bitboard, Bitboard)> = subsets(mask)
            .into_iter()
            .map(|occupied| (occupied, sliding_attacks(sq, occupied, directions)))
            .collect();
        // No attack set is empty, so an empty entry is a free one.
        let mut entries = vec![Bitboard::EMPTY; attacks.len()];
        loop {
            let candidate = Magic {
                mask,
                magic: rng.next_sparse_u64(),
                shift: 64 - mask.popcount(),
                offset: 0,
            };
            entries.fill(Bitboard::EMPTY);
            let fits = attacks.iter().all(|&(occupied, attack)| {
                let entry = &mut entries[candidate.index(occupied)];
                // Sharing an entry is fine only if the attacks are the same.
                let suits = entry.is_empty() || *entry == attack;
                *entry = attack;
                suits
            });
            if fits {
                return candidate.magic;
            }
        }
    }

    #[test]
    fn the_numbers_are_those_that_the_search_finds() {
        let mut rng = Rng::new(SEED);
        let mut find = |directions: &Directions| -> [u64; 64] {
            std::array::from_fn(|index| find_magic(Square::new(index as u8), directions, &mut rng))
        };
        assert_eq!(find(&BISHOP_DIRECTIONS), BISHOP_MAGICS);
        assert_eq!(find(&ROOK_DIRECTIONS), ROOK_MAGICS);
    }

    #[test]
    fn masks_leave_out_the_ray_ends() {
        let rook_a1 = relevant_mask(Square::A1, &ROOK_DIRECTIONS);
        assert_eq!(rook_a1.popcount(), 12);
        assert!(!rook_a1.contains(Square::A1));
        assert!(!rook_a1.contains(Square::A8) && !rook_a1.contains(Square::H1));
        assert_eq!(relevant_mask(Square::E4, &ROOK_DIRECTIONS).popcount(), 10);
        assert_eq!(relevant_mask(Square::A1, &BISHOP_DIRECTIONS).popcount(), 6);
        assert_eq!(relevant_mask(Square::E4, &BISHOP_DIRECTIONS).popcount(), 9);
    }

    #[test]
    fn subsets_are_complete_and_distinct() {
        let mask = Bitboard::from_square(Square::B2)
            .with(Square::E4)
            .with(Square::G7);
        let all = subsets(mask);
        assert_eq!(all.len(), 8);
        for (i, &a) in all.iter().enumerate() {
            assert_eq!(a & mask, a);
            assert!(all[i + 1..].iter().all(|&b| b != a));
        }
    }

    #[test]
    fn table_has_one_entry_per_arrangement() {
        // 2^(squares in mask) entries per square, summed over the board.
        assert_eq!(SLIDERS.table.len(), 5_248 + 102_400);
    }

    #[test]
    fn lookups_match_ray_walking_for_every_arrangement() {
        let sliders = &*SLIDERS;
        for sq in Square::all() {
            for occupied in subsets(relevant_mask(sq, &BISHOP_DIRECTIONS)) {
                let expected = sliding_attacks(sq, occupied, &BISHOP_DIRECTIONS);
                assert_eq!(sliders.bishop(sq, occupied), expected, "bishop {sq}");
            }
            for occupied in subsets(relevant_mask(sq, &ROOK_DIRECTIONS)) {
                let expected = sliding_attacks(sq, occupied, &ROOK_DIRECTIONS);
                assert_eq!(sliders.rook(sq, occupied), expected, "rook {sq}");
            }
        }
    }

    #[test]
    fn lookups_ignore_squares_outside_the_mask() {
        // Whole-board occupancies, dense and sparse, with pieces on the ray ends
        // and off the rays as well.
        let sliders = &*SLIDERS;
        let mut rng = Rng::new(1);
        for round in 0..500 {
            let occupied = if round % 2 == 0 {
                Bitboard(rng.next_u64())
            } else {
                Bitboard(rng.next_sparse_u64())
            };
            for sq in Square::all() {
                let bishop = sliding_attacks(sq, occupied, &BISHOP_DIRECTIONS);
                let rook = sliding_attacks(sq, occupied, &ROOK_DIRECTIONS);
                assert_eq!(sliders.bishop(sq, occupied), bishop, "bishop {sq}");
                assert_eq!(sliders.rook(sq, occupied), rook, "rook {sq}");
            }
        }
    }
}
