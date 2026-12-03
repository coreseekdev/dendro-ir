//! Adaptive execution: use observed cardinalities to decide whether the plan
//! should be re-optimized while running.

/// What the executor should do after comparing estimated and actual rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdaptiveAction {
    /// The estimate is close enough; keep the current plan.
    Keep,
    /// The estimate drifted far enough that a new plan is likely better.
    Replan,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdaptivePolicy {
    /// Ratio (larger over smaller) that triggers re-optimization.
    pub factor: f64,
}

impl Default for AdaptivePolicy {
    fn default() -> Self {
        Self { factor: 4.0 }
    }
}

impl AdaptivePolicy {
    pub fn new(factor: f64) -> Self {
        Self {
            factor: factor.max(1.0),
        }
    }

    pub fn decide(&self, estimated: f64, actual: f64) -> AdaptiveAction {
        let estimated = estimated.max(0.0);
        let actual = actual.max(0.0);
        if estimated == 0.0 && actual == 0.0 {
            return AdaptiveAction::Keep;
        }
        let larger = estimated.max(actual);
        let smaller = estimated.min(actual);
        let ratio = if smaller <= f64::EPSILON {
            f64::INFINITY
        } else {
            larger / smaller
        };
        if ratio >= self.factor {
            AdaptiveAction::Replan
        } else {
            AdaptiveAction::Keep
        }
    }
}
