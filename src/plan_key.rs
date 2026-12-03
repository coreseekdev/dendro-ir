//! Plan cache key.
//!
//! The key must be stable across processes and include everything that changes
//! the meaning of a cached plan: the plan bytes themselves, the parameter slots
//! it expects, the catalog version it was bound against, the branch it reads,
//! and the ISA the bitcode targets.

use crate::bitcode::{self, BitcodeProgram};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanKey {
    pub hash: u64,
    pub params: Vec<u16>,
    pub catalog_version: String,
    pub branch: String,
    pub isa_version: u32,
    /// Commit the plan was bound against (git-like snapshot).
    pub snapshot: Option<u64>,
    /// Version of the table statistics the plan was costed with.  Bumped
    /// whenever `ANALYZE`/stats updates land, so stale cost decisions miss.
    pub stats_version: u64,
}

impl PlanKey {
    /// Build a key from the encoded plan.  The hash covers the canonical
    /// (unabbreviated) encoding so abbreviation changes cannot churn the key.
    pub fn for_plan(
        program: &BitcodeProgram,
        catalog_version: impl Into<String>,
        branch: impl Into<String>,
    ) -> Result<Self, String> {
        let bytes = bitcode::encode_unabbreviated(program)?;
        let mut params: Vec<u16> = program
            .scalar_programs
            .iter()
            .flat_map(|scalar| scalar.param_slots.iter().copied())
            .collect();
        params.sort_unstable();
        params.dedup();
        Ok(Self {
            hash: fnv1a64(&bytes),
            params,
            catalog_version: catalog_version.into(),
            branch: branch.into(),
            isa_version: program.isa_version,
            snapshot: None,
            stats_version: 0,
        })
    }

    pub fn with_snapshot(mut self, snapshot: u64) -> Self {
        self.snapshot = Some(snapshot);
        self
    }

    /// Pin the statistics version used to cost the plan.
    pub fn with_stats_version(mut self, stats_version: u64) -> Self {
        self.stats_version = stats_version;
        self
    }

    pub fn hash_hex(&self) -> String {
        format!("{:016x}", self.hash)
    }

    /// Two keys may share a cached plan only when every component matches.
    pub fn matches(&self, other: &Self) -> bool {
        self.hash == other.hash
            && self.params == other.params
            && self.catalog_version == other.catalog_version
            && self.branch == other.branch
            && self.isa_version == other.isa_version
            && self.snapshot == other.snapshot
            && self.stats_version == other.stats_version
    }
}

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
