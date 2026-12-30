//! From the hidden layers to the score: the small part of the network that is
//! worked out afresh for every position.
//!
//! The arithmetic is described in the parent module. It is written in plain
//! Rust and again with the vector instructions of the processor (AVX2, and
//! AVX-VNNI where there is any), and gives the same whole numbers either way.
//! For WebAssembly the three steps that take the longest have versions of
//! their own, too.

use super::network::Layer;
use super::{
    FIRST, FIRST_OUT, FIRST_SHIFT, HIDDEN, ONE, OUTPUT_SHIFT, PRODUCT_SHIFT, QA, SECOND,
    SECOND_SHIFT, SQUARE_SHIFT,
};

/// Products that the first dense layer takes in at a time.
const BLOCK: usize = 4;

/// The products of both hidden layers' neurons, the side to move's first.
#[repr(align(32))]
struct Products([u8; HIDDEN]);

/// The dense layers' weights for one output bucket, laid out for vector
/// instructions.
#[derive(Clone)]
#[repr(align(64))]
pub(super) struct Dense {
    /// By block of products, then by neuron, then by product in the block.
    first_weights: [[[i8; BLOCK]; FIRST]; HIDDEN / BLOCK],
    first_biases: [i32; FIRST],
    /// By pair of values handed on, then by neuron, then by value in the pair.
    second_weights: [[[i16; 2]; SECOND]; FIRST_OUT / 2],
    second_biases: [i32; SECOND],
    output_weights: [i16; SECOND],
    output_bias: i32,
}

impl Dense {
    pub(super) const ZERO: Dense = Dense {
        first_weights: [[[0; BLOCK]; FIRST]; HIDDEN / BLOCK],
        first_biases: [0; FIRST],
        second_weights: [[[0; 2]; SECOND]; FIRST_OUT / 2],
        second_biases: [0; SECOND],
        output_weights: [0; SECOND],
        output_bias: 0,
    };

    /// Sets the weight by which `product` counts in `neuron` of the first
    /// layer. It must not be beyond `MAX_FIRST_WEIGHT`.
    pub(super) fn set_first_weight(&mut self, product: usize, neuron: usize, weight: i8) {
        self.first_weights[product / BLOCK][neuron][product % BLOCK] = weight;
    }

    pub(super) fn set_first_biases(&mut self, biases: [i32; FIRST]) {
        self.first_biases = biases;
    }

    /// Sets the weight by which the value handed on at `input` counts in
    /// `neuron` of the second layer.
    pub(super) fn set_second_weight(&mut self, input: usize, neuron: usize, weight: i16) {
        self.second_weights[input / 2][neuron][input % 2] = weight;
    }

    pub(super) fn set_second_biases(&mut self, biases: [i32; SECOND]) {
        self.second_biases = biases;
    }

    pub(super) fn set_output_weights(&mut self, weights: [i16; SECOND]) {
        self.output_weights = weights;
    }

    pub(super) fn set_output_bias(&mut self, bias: i32) {
        self.output_bias = bias;
    }

    /// The score in centipawns, from the hidden layers of the side to move and
    /// of the other side.
    #[inline(always)]
    pub(super) fn score(&self, us: &Layer, them: &Layer) -> i32 {
        let mut products = Products([0; HIDDEN]);
        let (ours, theirs) = products.0.split_at_mut(HIDDEN / 2);
        multiply_pairs(us, ours);
        multiply_pairs(them, theirs);
        let first = self.first_sums(products.0.as_chunks::<BLOCK>().0);

        let mut handed_on = [0; FIRST_OUT];
        let (clamped, squared) = handed_on.split_at_mut(FIRST);
        for ((clamped, squared), sum) in clamped.iter_mut().zip(squared).zip(first) {
            let value = (sum >> FIRST_SHIFT).clamp(-ONE, ONE);
            *clamped = value.max(0) as i16;
            *squared = ((value * value) >> SQUARE_SHIFT) as i16;
        }

        let second = self.second_sums(handed_on.as_chunks::<2>().0);

        let mut output = self.output_bias;
        for (sum, &weight) in second.into_iter().zip(&self.output_weights) {
            let value = (sum >> SECOND_SHIFT).clamp(0, ONE);
            output += ((value * value) >> SQUARE_SHIFT) * i32::from(weight);
        }
        output >> OUTPUT_SHIFT
    }
}

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
mod plain {
    use super::*;

    impl Dense {
        /// The sums of the first dense layer, given the products by blocks.
        #[inline(always)]
        pub(super) fn first_sums(&self, blocks: &[[u8; BLOCK]]) -> [i32; FIRST] {
            let mut sums = self.first_biases;
            for (block, weights) in blocks.iter().zip(&self.first_weights) {
                for (sum, weights) in sums.iter_mut().zip(weights) {
                    for (&product, &weight) in block.iter().zip(weights) {
                        *sum += i32::from(product) * i32::from(weight);
                    }
                }
            }
            sums
        }

        /// The sums of the second dense layer, given its inputs by pairs.
        #[inline(always)]
        pub(super) fn second_sums(&self, pairs: &[[i16; 2]]) -> [i32; SECOND] {
            let mut sums = self.second_biases;
            for (pair, weights) in pairs.iter().zip(&self.second_weights) {
                for (sum, weights) in sums.iter_mut().zip(weights) {
                    *sum += i32::from(pair[0]) * i32::from(weights[0])
                        + i32::from(pair[1]) * i32::from(weights[1]);
                }
            }
            sums
        }
    }

    /// Multiplies the first half of a hidden layer's neurons with the second.
    #[inline(always)]
    pub(super) fn multiply_pairs(hidden: &Layer, products: &mut [u8]) {
        let (left, right) = hidden.0.split_at(HIDDEN / 2);
        for ((product, &a), &b) in products.iter_mut().zip(left).zip(right) {
            let clamp = |x: i16| x.clamp(0, QA as i16) as u16;
            // Rounded to the nearest, as most products are small.
            let rounded = clamp(a) * clamp(b) + (1 << (PRODUCT_SHIFT - 1));
            *product = (rounded >> PRODUCT_SHIFT) as u8;
        }
    }
}
#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
use plain::multiply_pairs;

/// The same steps for WebAssembly, with vectors of 16 bytes.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod wasm {
    use std::arch::wasm32::*;

    use super::*;

    /// Reads a vector of 16-bit numbers.
    #[allow(unsafe_code)]
    fn load(numbers: &[i16; 8]) -> v128 {
        // SAFETY: the reference covers exactly the 16 bytes that are read; any
        // alignment will do.
        unsafe { v128_load(numbers.as_ptr().cast()) }
    }

    /// Reads eight 8-bit numbers and widens them to 16 bits.
    #[allow(unsafe_code)]
    fn load_narrow(numbers: &[[i8; BLOCK]; 2]) -> v128 {
        // SAFETY: the reference covers exactly the 8 bytes that are read; any
        // alignment will do.
        unsafe { i16x8_load_extend_i8x8(numbers.as_ptr().cast()) }
    }

    impl Dense {
        pub(super) fn first_sums(&self, blocks: &[[u8; BLOCK]]) -> [i32; FIRST] {
            // Two neurons to a vector, each with one sum for the first two
            // products of every block and one for the other two.
            let mut halves = [i32x4_splat(0); FIRST / 2];
            for (block, weights) in blocks.iter().zip(&self.first_weights) {
                let [a, b, c, d] = block.map(i16::from);
                let block = i16x8(a, b, c, d, a, b, c, d);
                for (sums, weights) in halves.iter_mut().zip(weights.as_chunks().0) {
                    let terms = i32x4_dot_i16x8(block, load_narrow(weights));
                    *sums = i32x4_add(*sums, terms);
                }
            }
            let mut sums = self.first_biases;
            for (sums, halves) in sums.as_chunks_mut::<2>().0.iter_mut().zip(halves) {
                sums[0] += i32x4_extract_lane::<0>(halves) + i32x4_extract_lane::<1>(halves);
                sums[1] += i32x4_extract_lane::<2>(halves) + i32x4_extract_lane::<3>(halves);
            }
            sums
        }

        pub(super) fn second_sums(&self, pairs: &[[i16; 2]]) -> [i32; SECOND] {
            let mut quads = [i32x4_splat(0); SECOND / 4];
            for (&[a, b], weights) in pairs.iter().zip(&self.second_weights) {
                let pair = i16x8(a, b, a, b, a, b, a, b);
                let weights = weights.as_flattened().as_chunks().0;
                for (sums, weights) in quads.iter_mut().zip(weights) {
                    *sums = i32x4_add(*sums, i32x4_dot_i16x8(pair, load(weights)));
                }
            }
            let mut sums = self.second_biases;
            for (sums, quad) in sums.as_chunks_mut::<4>().0.iter_mut().zip(quads) {
                sums[0] += i32x4_extract_lane::<0>(quad);
                sums[1] += i32x4_extract_lane::<1>(quad);
                sums[2] += i32x4_extract_lane::<2>(quad);
                sums[3] += i32x4_extract_lane::<3>(quad);
            }
            sums
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn multiply_pairs(hidden: &Layer, products: &mut [u8]) {
        let clamp = |sums: &[i16; 8]| {
            let positive = i16x8_max(load(sums), i16x8_splat(0));
            i16x8_min(positive, i16x8_splat(QA as i16))
        };
        let multiply = |a: &[i16; 8], b: &[i16; 8]| {
            let half = u16x8_splat(1 << (PRODUCT_SHIFT - 1));
            let rounded = i16x8_add(i16x8_mul(clamp(a), clamp(b)), half);
            u16x8_shr(rounded, PRODUCT_SHIFT)
        };
        let (left, right) = hidden.0.split_at(HIDDEN / 2);
        let left = left.as_chunks().0.as_chunks::<2>().0;
        let right = right.as_chunks().0.as_chunks::<2>().0;
        let products = products.as_chunks_mut::<16>().0;
        for (products, (a, b)) in products.iter_mut().zip(left.iter().zip(right)) {
            let packed = u8x16_narrow_i16x8(multiply(&a[0], &b[0]), multiply(&a[1], &b[1]));
            // SAFETY: the reference covers exactly the 16 bytes that are
            // written; any alignment will do.
            unsafe { v128_store(products.as_mut_ptr().cast(), packed) };
        }
    }
}
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
use wasm::multiply_pairs;

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::*;

    use super::super::MAX_FIRST_WEIGHT;
    use super::*;

    /// Reads 32 bytes, in whatever numbers they are.
    #[target_feature(enable = "avx2")]
    #[allow(unsafe_code)]
    fn load<T: Number, const N: usize>(numbers: &[T; N]) -> __m256i {
        const { assert!(size_of::<[T; N]>() == 32) };
        // SAFETY: the reference covers exactly the 32 bytes that are read,
        // which are plain numbers; any alignment will do.
        unsafe { _mm256_loadu_si256(numbers.as_ptr().cast()) }
    }

    /// Writes 32 bytes.
    #[target_feature(enable = "avx2")]
    #[allow(unsafe_code)]
    fn store<T: Number, const N: usize>(numbers: &mut [T; N], vector: __m256i) {
        const { assert!(size_of::<[T; N]>() == 32) };
        // SAFETY: the reference covers exactly the 32 bytes that are written,
        // and any bits make a valid number; any alignment will do.
        unsafe { _mm256_storeu_si256(numbers.as_mut_ptr().cast(), vector) }
    }

    /// Numbers for which any bits are valid, alone or in small arrays.
    trait Number: Copy {}
    impl Number for u8 {}
    impl Number for i16 {}
    impl Number for i32 {}
    impl Number for [i8; BLOCK] {}
    impl Number for [i16; 2] {}

    impl Dense {
        /// `score`, with AVX2 instructions.
        #[target_feature(enable = "avx2")]
        pub(in crate::nnue) fn score_avx2(&self, us: &Layer, them: &Layer) -> i32 {
            let products = multiply_all_pairs(us, them);
            // One vector of sums, worked out in two halves that do not wait for
            // each other.
            let ones = _mm256_set1_epi16(1);
            let term = |block: &[u8; BLOCK], weights: &[[i8; BLOCK]; FIRST]| {
                let block = _mm256_set1_epi32(i32::from_le_bytes(*block));
                const { assert!(2 * 255 * MAX_FIRST_WEIGHT < 1 << 15, "pairs fit 16 bits") };
                let pairs = _mm256_maddubs_epi16(block, load(weights));
                _mm256_madd_epi16(pairs, ones)
            };
            let blocks = products.0.as_chunks::<BLOCK>().0.as_chunks::<2>().0;
            let weights = self.first_weights.as_chunks::<2>().0;
            let mut even = load(&self.first_biases);
            let mut odd = _mm256_setzero_si256();
            for (blocks, weights) in blocks.iter().zip(weights) {
                even = _mm256_add_epi32(even, term(&blocks[0], &weights[0]));
                odd = _mm256_add_epi32(odd, term(&blocks[1], &weights[1]));
            }
            self.score_from(_mm256_add_epi32(even, odd))
        }

        /// `score` for newer processors, which multiply and add up a whole
        /// block with one instruction (AVX-VNNI).
        #[target_feature(enable = "avx2,avxvnni")]
        pub(in crate::nnue) fn score_vnni(&self, us: &Layer, them: &Layer) -> i32 {
            // Each instruction takes a few cycles, during which others can
            // start if they add to other sums.
            const APART: usize = 8;
            let products = multiply_all_pairs(us, them);
            let blocks = products.0.as_chunks::<BLOCK>().0.as_chunks::<APART>().0;
            let weights = self.first_weights.as_chunks::<APART>().0;
            let mut parts = [_mm256_setzero_si256(); APART];
            for (blocks, weights) in blocks.iter().zip(weights) {
                for ((part, block), weights) in parts.iter_mut().zip(blocks).zip(weights) {
                    let block = _mm256_set1_epi32(i32::from_le_bytes(*block));
                    *part = _mm256_dpbusd_avx_epi32(*part, block, load(weights));
                }
            }
            let biases = load(&self.first_biases);
            self.score_from(
                parts
                    .into_iter()
                    .fold(biases, |sums, part| _mm256_add_epi32(sums, part)),
            )
        }

        /// The score, given the sums of the first dense layer.
        #[target_feature(enable = "avx2")]
        fn score_from(&self, first: __m256i) -> i32 {
            const { assert!(FIRST == 8 && SECOND == 32, "each sum has its place") };
            // What it hands on, as sixteen 16-bit numbers: the clamped values,
            // then their squares.
            let one = _mm256_set1_epi16(ONE as i16);
            let shifted = _mm256_srai_epi32::<{ FIRST_SHIFT as i32 }>(first);
            let twice = pack(shifted, shifted);
            let clamped = _mm256_min_epi16(_mm256_max_epi16(twice, _mm256_setzero_si256()), one);
            // Kept from -ONE first: the lowest 16-bit number has no opposite.
            let bounded = _mm256_max_epi16(twice, _mm256_set1_epi16(-(ONE as i16)));
            let squared = square(_mm256_min_epi16(_mm256_abs_epi16(bounded), one));
            let handed_on = _mm256_blend_epi32::<0b1111_0000>(clamped, squared);

            // The second dense layer: four vectors of sums.
            let mut second = [_mm256_setzero_si256(); SECOND / 8];
            for (sums, biases) in second.iter_mut().zip(self.second_biases.as_chunks::<8>().0) {
                *sums = load(biases);
            }
            for (index, weights) in self.second_weights.iter().enumerate() {
                let index = _mm256_set1_epi32(index as i32);
                let pair = _mm256_permutevar8x32_epi32(handed_on, index);
                for (sums, weights) in second.iter_mut().zip(weights.as_chunks::<8>().0) {
                    *sums = _mm256_add_epi32(*sums, _mm256_madd_epi16(pair, load(weights)));
                }
            }

            // The output.
            let mut output = _mm256_setzero_si256();
            let sums = second.as_chunks::<2>().0;
            let weights = self.output_weights.as_chunks::<16>().0;
            for (&[low, high], weights) in sums.iter().zip(weights) {
                let values = pack(
                    _mm256_srai_epi32::<{ SECOND_SHIFT as i32 }>(low),
                    _mm256_srai_epi32::<{ SECOND_SHIFT as i32 }>(high),
                );
                let clamped =
                    _mm256_min_epi16(_mm256_max_epi16(values, _mm256_setzero_si256()), one);
                let terms = _mm256_madd_epi16(square(clamped), load(weights));
                output = _mm256_add_epi32(output, terms);
            }
            let mut lanes = [0; 8];
            store(&mut lanes, output);
            (self.output_bias + lanes.iter().sum::<i32>()) >> OUTPUT_SHIFT
        }
    }

    /// Two vectors of 32-bit numbers as one of 16-bit numbers, in order. What
    /// does not fit becomes the nearest number that does.
    #[target_feature(enable = "avx2")]
    fn pack(low: __m256i, high: __m256i) -> __m256i {
        // Packing works on each half of the vectors apart, which the
        // permutation puts right.
        _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packs_epi32(low, high))
    }

    /// The products of both hidden layers.
    #[target_feature(enable = "avx2")]
    fn multiply_all_pairs(us: &Layer, them: &Layer) -> Products {
        let mut products = Products([0; HIDDEN]);
        let (vectors, _) = products.0.as_chunks_mut::<32>();
        let (ours, theirs) = vectors.split_at_mut(HIDDEN / 64);
        multiply_pairs_avx2(us, ours);
        multiply_pairs_avx2(them, theirs);
        products
    }

    /// `multiply_pairs`, 32 products at a time.
    #[target_feature(enable = "avx2")]
    fn multiply_pairs_avx2(hidden: &Layer, products: &mut [[u8; 32]]) {
        // Multiplying with rounding divides by 2^15, so the factors are first
        // multiplied by 2^7 between them.
        const { assert!(15 - PRODUCT_SHIFT == 3 + 4) };
        let clamp = |sums: &[i16; 16]| {
            let clamped = _mm256_max_epi16(load(sums), _mm256_setzero_si256());
            _mm256_min_epi16(clamped, _mm256_set1_epi16(QA as i16))
        };
        let multiply = |a: &[i16; 16], b: &[i16; 16]| {
            let (a, b) = (clamp(a), clamp(b));
            _mm256_mulhrs_epi16(_mm256_slli_epi16::<3>(a), _mm256_slli_epi16::<4>(b))
        };
        let (left, right) = hidden.0.split_at(HIDDEN / 2);
        let left = left.as_chunks::<16>().0.as_chunks::<2>().0;
        let right = right.as_chunks::<16>().0.as_chunks::<2>().0;
        for (products, (a, b)) in products.iter_mut().zip(left.iter().zip(right)) {
            let low = multiply(&a[0], &b[0]);
            let high = multiply(&a[1], &b[1]);
            // As in `pack`.
            let packed = _mm256_packus_epi16(low, high);
            store(products, _mm256_permute4x64_epi64::<0b11_01_10_00>(packed));
        }
    }

    /// The squares of values from 0 to `ONE`, divided by 2^SQUARE_SHIFT.
    #[target_feature(enable = "avx2")]
    fn square(values: __m256i) -> __m256i {
        // The upper half of the 32-bit product divides by 2^16, so each factor
        // is first multiplied by 2^3.
        const { assert!(16 - SQUARE_SHIFT == 6) };
        let scaled = _mm256_slli_epi16::<3>(values);
        _mm256_mulhi_epi16(scaled, scaled)
    }
}

#[cfg(test)]
mod tests {
    use super::super::MAX_FIRST_WEIGHT;
    use super::*;
    use crate::rng::Rng;

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn vector_instructions_do_not_change_the_score() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut rng = Rng::new(17);
        let mut number = |limit: i64| (rng.next_u64() % (2 * limit as u64 + 1)) as i64 - limit;
        for round in 0..200 {
            // Up to the largest weights that can occur, now and then.
            let size = match round % 10 {
                0 => i64::from(MAX_FIRST_WEIGHT),
                _ => 20,
            };
            let mut dense = Dense::ZERO;
            for product in 0..HIDDEN {
                for neuron in 0..FIRST {
                    dense.set_first_weight(product, neuron, number(size) as i8);
                }
            }
            for input in 0..FIRST_OUT {
                for neuron in 0..SECOND {
                    dense.set_second_weight(input, neuron, number(size * 10) as i16);
                }
            }
            dense.set_first_biases(std::array::from_fn(|_| number(20_000) as i32));
            dense.set_second_biases(std::array::from_fn(|_| number(200_000) as i32));
            dense.set_output_weights(std::array::from_fn(|_| number(3_000) as i16));
            dense.set_output_bias(number(1_000_000) as i32);
            let mut hidden = || {
                let mut layer = Layer::ZERO;
                layer.0.fill_with(|| number(400) as i16);
                layer
            };
            let (us, them) = (hidden(), hidden());
            // SAFETY: the processor has AVX2, as was checked above.
            #[allow(unsafe_code)]
            let fast = unsafe { dense.score_avx2(&us, &them) };
            assert_eq!(fast, dense.score(&us, &them));
            if std::arch::is_x86_feature_detected!("avxvnni") {
                // SAFETY: the processor has AVX-VNNI as well.
                #[allow(unsafe_code)]
                let fastest = unsafe { dense.score_vnni(&us, &them) };
                assert_eq!(fastest, fast);
            }
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn vector_instructions_agree_far_below_zero() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        // Every weight as low as it gets and every neuron at full activation:
        // the sums do not even fit 16 bits once they are scaled down.
        let mut dense = Dense::ZERO;
        for product in 0..HIDDEN {
            for neuron in 0..FIRST {
                dense.set_first_weight(product, neuron, -MAX_FIRST_WEIGHT as i8);
            }
        }
        for input in 0..FIRST_OUT {
            for neuron in 0..SECOND {
                dense.set_second_weight(input, neuron, 40);
            }
        }
        dense.set_output_weights([300; SECOND]);
        let mut full = Layer::ZERO;
        full.0.fill(QA as i16);
        let expected = dense.score(&full, &full);
        assert!(expected > 0);
        // SAFETY: the processor has AVX2, as was checked above.
        #[allow(unsafe_code)]
        let fast = unsafe { dense.score_avx2(&full, &full) };
        assert_eq!(fast, expected);
        if std::arch::is_x86_feature_detected!("avxvnni") {
            // SAFETY: the processor has AVX-VNNI as well.
            #[allow(unsafe_code)]
            let fastest = unsafe { dense.score_vnni(&full, &full) };
            assert_eq!(fastest, expected);
        }
    }
}
