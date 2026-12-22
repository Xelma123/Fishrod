//! The network's weights and how they are read from a file.

use std::path::Path;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use super::{FORMAT_VERSION, HEADER_BYTES, HIDDEN, INPUTS, MAGIC, OUTPUT_BUCKETS, QA, QB, SCALE};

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
    /// For each output bucket, the weights of the hidden layer of the side
    /// to move, then those of the other side's.
    pub(super) output_weights: [[Layer; 2]; OUTPUT_BUCKETS],
    pub(super) output_biases: [i32; OUTPUT_BUCKETS],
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
        let (header, mut weights) = bytes
            .split_at_checked(HEADER_BYTES)
            .ok_or("too short for a network")?;
        if header[..8] != MAGIC {
            return Err("not a Fishrod network".to_string());
        }
        let expected = [
            ("format version", FORMAT_VERSION),
            ("hidden layer size", HIDDEN as u32),
            ("number of king buckets", 1),
            ("number of output buckets", OUTPUT_BUCKETS as u32),
            ("hidden layer scale", QA as u32),
            ("output scale", QB as u32),
            ("centipawn scale", SCALE as u32),
        ];
        for ((name, expected), field) in expected.into_iter().zip(header[8..].chunks_exact(4)) {
            let found = u32::from_le_bytes([field[0], field[1], field[2], field[3]]);
            if found != expected {
                return Err(format!("{name} is {found} instead of {expected}"));
            }
        }
        let size = 2 * HIDDEN * (INPUTS + 1 + 2 * OUTPUT_BUCKETS) + 4 * OUTPUT_BUCKETS;
        if weights.len() != size {
            return Err(format!(
                "{} bytes of weights instead of {size}",
                weights.len()
            ));
        }

        let mut layer = || {
            let (row, rest) = weights.split_at(2 * HIDDEN);
            weights = rest;
            let mut layer = Layer::ZERO;
            for (value, bytes) in layer.0.iter_mut().zip(row.chunks_exact(2)) {
                *value = i16::from_le_bytes([bytes[0], bytes[1]]);
            }
            layer
        };
        let feature_weights = (0..INPUTS).map(|_| layer()).collect();
        let feature_biases = layer();
        let output_weights = std::array::from_fn(|_| [layer(), layer()]);
        let mut output_biases = [0; OUTPUT_BUCKETS];
        for (value, bytes) in output_biases.iter_mut().zip(weights.chunks_exact(4)) {
            *value = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        Ok(Network {
            feature_weights,
            feature_biases,
            output_weights,
            output_biases,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_network_is_valid() {
        let network = Network::parse(BUILT_IN).unwrap();
        assert_eq!(network.feature_weights.len(), INPUTS);
        // Larger output weights could overflow the evaluation's arithmetic.
        let largest = network
            .output_weights
            .iter()
            .flatten()
            .flat_map(|layer| layer.0)
            .map(i16::unsigned_abs)
            .max();
        assert!(largest <= Some(128), "{largest:?}");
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
