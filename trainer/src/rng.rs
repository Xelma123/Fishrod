//! A small pseudo-random number generator with a fixed seed, so that every run
//! of the trainer can be repeated. The algorithm is SplitMix64, the same as in
//! the engine, which keeps its own generator to itself.

/// SplitMix64 generator. The same seed always gives the same sequence.
#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    /// Creates a generator. Any seed works, zero included.
    pub fn new(seed: u64) -> Rng {
        Rng { state: seed }
    }

    /// One of many generators for the same seed. Each `stream` has its own
    /// sequence, unrelated to the others.
    pub fn stream(seed: u64, stream: u64) -> Rng {
        // Both numbers are scrambled first: SplitMix64 only counts up, so
        // seeds that differ by its step would give the same sequence shifted.
        Rng::new(Rng::new(seed).next_u64() ^ Rng::new(!stream).next_u64())
    }

    /// The next number of the sequence.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number below `limit`, which must not be zero.
    pub fn below(&mut self, limit: usize) -> usize {
        ((u128::from(self.next_u64()) * limit as u128) >> 64) as usize
    }

    /// A number from `low` up to `high`.
    pub fn between(&mut self, low: f32, high: f32) -> f32 {
        // 24 bits are all that an f32 can tell apart.
        let unit = (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32;
        low + (high - low) * unit
    }

    /// Puts `items` in random order, every order being equally likely
    /// (Fisher-Yates).
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for last in (1..items.len()).rev() {
            items.swap(last, self.below(last + 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_known_splitmix64_output() {
        let mut rng = Rng::new(0);
        assert_eq!(rng.next_u64(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(rng.next_u64(), 0x6E78_9E6A_A1B9_65F4);
    }

    #[test]
    fn numbers_stay_in_range() {
        let mut rng = Rng::new(1);
        let mut seen = [0; 5];
        for _ in 0..5_000 {
            seen[rng.below(5)] += 1;
            assert!((-0.5..=2.0).contains(&rng.between(-0.5, 2.0)));
        }
        assert!(seen.iter().all(|&count| (900..1_100).contains(&count)));
    }

    #[test]
    fn shuffling_keeps_every_item() {
        let mut items: Vec<u32> = (0..1_000).collect();
        Rng::stream(1, 2).shuffle(&mut items);
        let mut other: Vec<u32> = (0..1_000).collect();
        Rng::stream(1, 3).shuffle(&mut other);
        assert_ne!(items, other);
        items.sort_unstable();
        assert!(items.into_iter().eq(0..1_000));
    }
}
