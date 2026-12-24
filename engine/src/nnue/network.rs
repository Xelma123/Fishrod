//! The network's weights and how they are read from a file.

use std::path::Path;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use super::dense::Dense;
use super::{
    FIRST, FIRST_OUT, FORMAT_VERSION, HEADER_BYTES, HIDDEN, INPUTS, MAGIC, MAX_FIRST_WEIGHT,
    OUTPUT_BUCKETS, QA, QB, SCALE, SECOND,
};

/// One number per neuron of the hidden layer, aligned for vector
/// instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(align(64))]
pub(super) struct Layer(pub(super) [i16; HIDDEN]);

impl Layer {
    pub(super) const ZERO: Layer = Layer([0; HIDDEN]);
}

/// The weights of an evaluation network, as whole numbers.
pub(super) struct Network {
    /// For each input, what it adds to the hidden layer.
    pub(super) feature_weights: Box<[Layer]>,
    pub(super) feature_biases: Layer,
    /// The dense layers of each output bucket.
    pub(super) dense: Box<[Dense]>,
}

/// The network that is built into the program.
static BUILT_IN: &[u8] = include_bytes!("../../net/fishrod.nnue");

/// The network that new evaluators use.
static CURRENT: LazyLock<RwLock<Arc<Network>>> = LazyLock::new(|| RwLock::new(built_in()));

fn built_in() -> Arc<Network> {
    Arc::new(Network::parse(BUILT_IN).expect("the built-in network is valid"))
}

/// The network that new evaluators use: the built-in one, unless another has
/// been loaded.
pub(super) fn network() -> Arc<Network> {
    Arc::clone(&CURRENT.read().unwrap_or_else(PoisonError::into_inner))
}

/// Makes new evaluators use the network in the file at `path`, or the
/// built-in one again if there is no path. An error leaves things as they are.
pub fn load_network(path: Option<&Path>) -> Result<(), String> {
    let network = match path {
        Some(path) => {
            let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
            Arc::new(Network::parse(&bytes)?)
        }
        None => built_in(),
    };
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = network;
    Ok(())
}

impl Network {
    /// Reads a network file. The error says what is wrong with it.
    pub(super) fn parse(bytes: &[u8]) -> Result<Network, String> {
        let (header, weights) = bytes
            .split_at_checked(HEADER_BYTES)
            .ok_or("too short for a network")?;
        if header[..8] != MAGIC {
            return Err("not a Fishrod network".to_string());
        }
        let expected = [
            ("format version", FORMAT_VERSION),
            ("hidden layer size", HIDDEN as u32),
            ("first dense layer size", FIRST as u32),
            ("second dense layer size", SECOND as u32),
            ("number of output buckets", OUTPUT_BUCKETS as u32),
            ("hidden layer scale", QA as u32),
            ("dense layer scale", QB as u32),
            ("centipawn scale", SCALE as u32),
        ];
        for ((name, expected), field) in expected.into_iter().zip(header[8..].chunks_exact(4)) {
            let found = u32::from_le_bytes([field[0], field[1], field[2], field[3]]);
            if found != expected {
                return Err(format!("{name} is {found} instead of {expected}"));
            }
        }
        let dense =
            HIDDEN * FIRST + 4 * FIRST + 2 * FIRST_OUT * SECOND + 4 * SECOND + 2 * SECOND + 4;
        let size = 2 * HIDDEN * (INPUTS + 1) + OUTPUT_BUCKETS * dense;
        if weights.len() != size {
            return Err(format!(
                "{} bytes of weights instead of {size}",
                weights.len()
            ));
        }

        let mut numbers = Numbers(weights);
        let mut layer = || {
            let mut layer = Layer::ZERO;
            layer.0.fill_with(|| numbers.next_i16());
            layer
        };
        let feature_weights = (0..INPUTS).map(|_| layer()).collect();
        let feature_biases = layer();
        let mut dense = vec![Dense::ZERO; OUTPUT_BUCKETS].into_boxed_slice();
        for dense in &mut dense {
            for neuron in 0..FIRST {
                for product in 0..HIDDEN {
                    let weight = numbers.next_i8();
                    if i32::from(weight).abs() > MAX_FIRST_WEIGHT {
                        return Err(format!("a weight of {weight} is too large"));
                    }
                    dense.set_first_weight(product, neuron, weight);
                }
            }
        }
        for dense in &mut dense {
            dense.set_first_biases(std::array::from_fn(|_| numbers.next_i32()));
        }
        for dense in &mut dense {
            for neuron in 0..SECOND {
                for input in 0..FIRST_OUT {
                    dense.set_second_weight(input, neuron, numbers.next_i16());
                }
            }
        }
        for dense in &mut dense {
            dense.set_second_biases(std::array::from_fn(|_| numbers.next_i32()));
        }
        for dense in &mut dense {
            dense.set_output_weights(std::array::from_fn(|_| numbers.next_i16()));
        }
        for dense in &mut dense {
            dense.set_output_bias(numbers.next_i32());
        }
        Ok(Network {
            feature_weights,
            feature_biases,
            dense,
        })
    }
}

/// Takes little-endian numbers off the front of a list of bytes, which must be
/// long enough.
struct Numbers<'a>(&'a [u8]);

impl Numbers<'_> {
    fn next<const N: usize>(&mut self) -> [u8; N] {
        let (number, rest) = self
            .0
            .split_first_chunk()
            .expect("the length has been checked");
        self.0 = rest;
        *number
    }

    fn next_i8(&mut self) -> i8 {
        i8::from_le_bytes(self.next())
    }

    fn next_i16(&mut self) -> i16 {
        i16::from_le_bytes(self.next())
    }

    fn next_i32(&mut self) -> i32 {
        i32::from_le_bytes(self.next())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_network_is_valid() {
        let network = Network::parse(BUILT_IN).unwrap();
        assert_eq!(network.feature_weights.len(), INPUTS);
        assert_eq!(network.dense.len(), OUTPUT_BUCKETS);
    }

    #[test]
    fn broken_files_are_refused() {
        let refused = |bytes: &[u8]| Network::parse(bytes).err().unwrap();
        assert_eq!(refused(&BUILT_IN[..20]), "too short for a network");
        assert!(refused(&BUILT_IN[..BUILT_IN.len() - 2]).contains("bytes of weights"));
        assert_eq!(refused(&[0; 100]), "not a Fishrod network");
        let mut other_size = BUILT_IN.to_vec();
        other_size[12] ^= 1;
        assert!(refused(&other_size).contains("hidden layer size"));
    }
}
