//! Deterministic network simulator for Raft tests (H48).

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    pub delay_ms: u64,
    pub drop_rate: f64,
    pub partitioned: bool,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            delay_ms: 0,
            drop_rate: 0.0,
            partitioned: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub at_ms: u64,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct NetworkSim {
    links: BTreeMap<(u32, u32), Link>,
    seed: u64,
    counter: u64,
}

impl NetworkSim {
    pub fn new(seed: u64) -> Self {
        Self {
            links: BTreeMap::new(),
            seed,
            counter: 0,
        }
    }

    pub fn link(&mut self, from: u32, to: u32, link: Link) {
        self.links.insert((from, to), link);
    }

    pub fn partition(&mut self, from: u32, to: u32) {
        self.link(from, to, Link {
            partitioned: true,
            ..Link::default()
        });
        self.link(to, from, Link {
            partitioned: true,
            ..Link::default()
        });
    }

    fn random(&mut self) -> f64 {
        self.counter = self.counter.wrapping_add(1);
        let mut value = self.seed ^ self.counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        value ^= value >> 30;
        value = value.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value ^= value >> 27;
        value = value.wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^= value >> 31;
        (value as f64) / (u64::MAX as f64)
    }

    pub fn send(&mut self, from: u32, to: u32, payload: Vec<u8>, now_ms: u64) -> Option<Delivery> {
        let link = self.links.get(&(from, to)).copied().unwrap_or_default();
        if link.partitioned {
            return None;
        }
        if link.drop_rate > 0.0 && self.random() < link.drop_rate {
            return None;
        }
        Some(Delivery {
            at_ms: now_ms.saturating_add(link.delay_ms),
            payload,
        })
    }
}

/// Stable order for deliveries at the same tick.
pub fn order(mut deliveries: Vec<Delivery>) -> Vec<Delivery> {
    deliveries.sort_by_key(|delivery| delivery.at_ms);
    deliveries
}
