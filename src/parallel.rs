//! Parallel/distributed plan properties (H5): fragment degrees and partitioning.

use std::collections::BTreeMap;

use crate::exec_plan::{ExchangeKind, ExecutionPlan, FragmentId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Partitioning {
    Single,
    Hash(Vec<u32>),
    Range(Vec<u32>),
    Replicated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentDegree {
    pub fragment: FragmentId,
    pub degree: u32,
}

/// Check that every fragment has a positive degree and that exchanges are
/// compatible with their partitioning:
/// - hash exchanges need partition keys;
/// - gather feeds a single consumer;
/// - broadcast fans out to single-degree targets.
pub fn validate_parallelism(
    plan: &ExecutionPlan,
    degrees: &[FragmentDegree],
) -> Result<(), String> {
    if degrees.len() != plan.fragments.len() {
        return Err(format!(
            "expected {} fragment degrees, got {}",
            plan.fragments.len(),
            degrees.len()
        ));
    }
    let mut by_fragment: BTreeMap<usize, u32> = BTreeMap::new();
    for degree in degrees {
        if degree.degree == 0 {
            return Err(format!("fragment {:?} has zero parallelism", degree.fragment));
        }
        if degree.fragment.0 as usize >= plan.fragments.len() {
            return Err(format!("degree for missing fragment {:?}", degree.fragment));
        }
        by_fragment.insert(degree.fragment.0 as usize, degree.degree);
    }
    for (index, fragment) in plan.fragments.iter().enumerate() {
        if !by_fragment.contains_key(&index) {
            return Err(format!("fragment {index} has no degree"));
        }
        for exchange in &fragment.exchanges {
            let target = exchange.target_fragment.0 as usize;
            let target_degree = *by_fragment
                .get(&target)
                .ok_or_else(|| format!("exchange target {target} has no degree"))?;
            match exchange.kind {
                ExchangeKind::Hash if exchange.partition_keys.is_empty() => {
                    return Err(format!("fragment {index}: hash exchange without keys"));
                }
                ExchangeKind::Gather if target_degree != 1 => {
                    return Err(format!(
                        "fragment {index}: gather feeds {target} with degree {target_degree}"
                    ));
                }
                ExchangeKind::Broadcast if target_degree != 1 => {
                    return Err(format!(
                        "fragment {index}: broadcast feeds {target} with degree {target_degree}"
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(())
}
