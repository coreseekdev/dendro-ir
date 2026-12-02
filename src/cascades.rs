//! Minimal Cascades search driver over the memo skeleton.
//!
//! The driver is intentionally rule-agnostic: normalization, exploration and
//! implementation rules all implement the same Rule trait.  A rule receives one
//! group and returns any newly discovered groups that should be explored.
//!
//! This is a skeleton, not a complete optimizer: there is no cost-model
//! propagation beyond per-expression costs, no branch-and-bound pruning, and no
//! built-in rule set.  Those land with the logical expression family.

use std::collections::BTreeSet;

use crate::memo::{GroupId, Memo};

/// Why a rule runs.  The driver currently applies all kinds in insertion order;
/// the tag is kept for future phase ordering and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuleKind {
    Normalize,
    Explore,
    Implement,
}

/// One transformation or implementation rule.
pub trait Rule {
    fn name(&self) -> &str;
    fn kind(&self) -> RuleKind;

    /// Apply the rule to one group.  Return groups that should be added to the
    /// worklist (including the current group if it should be revisited).
    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String>;
}

/// Cascades driver with a worklist and a hard step bound.
pub struct Cascades {
    rules: Vec<Box<dyn Rule>>,
    max_steps: usize,
}

impl Default for Cascades {
    fn default() -> Self {
        Self::new()
    }
}

impl Cascades {
    pub fn new() -> Self {
        Self {
            rules: Vec::new(),
            max_steps: 10_000,
        }
    }

    pub fn with_max_steps(mut self, max_steps: usize) -> Self {
        self.max_steps = max_steps;
        self
    }

    pub fn add_rule<R: Rule + 'static>(&mut self, rule: R) -> &mut Self {
        self.rules.push(Box::new(rule));
        self
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Explore from root, then choose the cheapest physical alternative in each
    /// group.  A failed rule aborts the search (no silent partial optimization).
    pub fn optimize(&self, memo: &mut Memo, root: GroupId) -> Result<(), String> {
        memo.validate()?;
        let mut worklist = BTreeSet::new();
        let mut queued = BTreeSet::new();
        worklist.insert(root);
        queued.insert(root);
        let mut steps = 0usize;

        while let Some(group) = worklist.pop_first() {
            if steps >= self.max_steps {
                return Err(format!(
                    "cascades exceeded {} steps at group {group:?}",
                    self.max_steps
                ));
            }
            steps += 1;
            for rule in &self.rules {
                let discovered = rule.apply(memo, group)?;
                for next in discovered {
                    if next.0 as usize >= memo.group_count() {
                        return Err(format!(
                            "rule {} returned missing group {next:?}",
                            rule.name()
                        ));
                    }
                    if queued.insert(next) {
                        worklist.insert(next);
                    }
                }
            }
        }

        memo.choose_all_best();
        memo.validate()
    }

    /// Run the normal search, then enforce a hard cost budget on the root.
    /// This is a reference branch-and-bound gate, not a full search prune.
    pub fn optimize_bounded(
        &self,
        memo: &mut Memo,
        root: GroupId,
        max_cost: f64,
    ) -> Result<(), String> {
        self.optimize(memo, root)?;
        match memo.best_cost(root) {
            Some(cost) if cost <= max_cost => Ok(()),
            Some(cost) => Err(format!(
                "cascades: best cost {cost} exceeds bound {max_cost}"
            )),
            None => Err("cascades: no physical plan within bound".to_string()),
        }
    }

    pub fn rule_names(&self) -> Vec<&str> {
        self.rules.iter().map(|rule| rule.name()).collect()
    }
}
