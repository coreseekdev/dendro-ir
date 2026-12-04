//! HyperLogLog distinct-count sketch (H25).
//!
//! Large ANALYZE runs cannot keep every value in a set, so NDV is estimated
//! from a fixed-size register array.  Precision 10 gives ~3.25% standard error
//! with 1 KiB of state.

use crate::plan_key::fnv1a64;
use crate::scalar::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HllSketch {
    precision: u8,
    registers: Vec<u8>,
}

impl HllSketch {
    pub fn new(precision: u8) -> Self {
        let precision = precision.clamp(4, 16);
        Self {
            precision,
            registers: vec![0; 1usize << precision],
        }
    }

    pub fn add(&mut self, value: &Value) {
        let hash = fnv1a64(format!("{value:?}").as_bytes());
        self.add_hash(hash);
    }

    pub fn add_hash(&mut self, hash: u64) {
        // Finalize the hash so sequential inputs do not correlate with the
        // high bits used as the register index.
        let hash = mix(hash);
        let index = (hash >> (64 - self.precision)) as usize;
        let shifted = hash << self.precision;
        let max_rank = 64 - self.precision + 1;
        let rank = if shifted == 0 {
            max_rank
        } else {
            (shifted.leading_zeros() as u8 + 1).min(max_rank)
        };
        let slot = &mut self.registers[index];
        *slot = (*slot).max(rank);
    }

    pub fn estimate(&self) -> u64 {
        let m = self.registers.len() as f64;
        let alpha = match self.registers.len() {
            16 => 0.673,
            32 => 0.697,
            64 => 0.709,
            _ => 0.7213 / (1.0 + 1.079 / m),
        };
        let sum: f64 = self
            .registers
            .iter()
            .map(|register| 2f64.powi(-(*register as i32)))
            .sum();
        let raw = alpha * m * m / sum;
        let zeros = self.registers.iter().filter(|register| **register == 0).count();
        let estimate = if raw <= 2.5 * m && zeros > 0 {
            m * (m / zeros as f64).ln()
        } else {
            raw
        };
        estimate.round().max(0.0) as u64
    }
}

fn mix(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}
