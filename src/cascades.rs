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

/// Bookkeeping from one search run.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SearchStats {
    /// Groups popped from the worklist.
    pub groups_explored: usize,
    /// Groups skipped because their best subtree cost already exceeded the bound.
    pub groups_pruned: usize,
    /// Rule invocations that completed.
    pub rules_applied: usize,
    /// Group expressions added during the search.
    pub exprs_added: usize,
    /// Total cost of the chosen root plan, when one exists.
    pub root_cost: Option<f64>,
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
        self.search(memo, root, None).map(|_| ())
    }

    /// Branch-and-bound search returning bookkeeping counters.
    pub fn optimize_with_bound(
        &self,
        memo: &mut Memo,
        root: GroupId,
        bound: Option<f64>,
    ) -> Result<SearchStats, String> {
        self.search(memo, root, bound)
    }

    /// Enforce a hard cost budget on the root.  The budget is a real prune
    /// during the search, not a post-check: a group whose best subtree cost is
    /// over budget is skipped together with its descendants.
    pub fn optimize_bounded(
        &self,
        memo: &mut Memo,
        root: GroupId,
        max_cost: f64,
    ) -> Result<SearchStats, String> {
        let stats = self.search(memo, root, Some(max_cost))?;
        match stats.root_cost {
            Some(cost) if cost <= max_cost => Ok(stats),
            Some(cost) => Err(format!(
                "cascades: best cost {cost} exceeds bound {max_cost}"
            )),
            None => Err("cascades: no physical plan within bound".to_string()),
        }
    }

    fn search(
        &self,
        memo: &mut Memo,
        root: GroupId,
        bound: Option<f64>,
    ) -> Result<SearchStats, String> {
        memo.validate()?;
        let mut stats = SearchStats::default();
        let mut worklist = BTreeSet::new();
        let mut queued = BTreeSet::new();
        worklist.insert(root);
        queued.insert(root);
        let mut steps = 0usize;
        // Branch-and-bound incumbent: the cheapest complete root plan found so
        // far tightens the prune limit as the search proceeds.
        let mut incumbent = bound;

        while let Some(group) = worklist.pop_first() {
            if steps >= self.max_steps {
                return Err(format!(
                    "cascades exceeded {} steps at group {group:?}",
                    self.max_steps
                ));
            }
            steps += 1;
            stats.groups_explored += 1;

            // Prune before expanding.  Costs are non-negative and additive, so a
            // subtree over budget can never sit under an under-budget root.
            if let (Some(limit), Some(cost)) = (incumbent, memo.best_cost(group)) {
                if cost > limit {
                    stats.groups_pruned += 1;
                    continue;
                }
            }

            let mut discovered_children = Vec::new();
            for rule in &self.rules {
                let before = memo.expr_count();
                let discovered = rule.apply(memo, group)?;
                stats.exprs_added += memo.expr_count() - before;
                stats.rules_applied += 1;
                for next in discovered {
                    if next.0 as usize >= memo.group_count() {
                        return Err(format!(
                            "rule {} returned missing group {next:?}",
                            rule.name()
                        ));
                    }
                    discovered_children.push(next);
                }
            }

            // Refresh bests so parents see real subtree costs and the bound can
            // prune as soon as a subtree exceeds it.  Once a complete root plan
            // exists its cost becomes the new incumbent.
            memo.choose_all_best_bounded(incumbent);
            if let Some(cost) = memo.best_cost(root) {
                incumbent = Some(incumbent.map_or(cost, |limit| limit.min(cost)));
            }

            // Bound check on the group itself: when this subtree is already
            // over budget there is no point exploring its children.
            if let (Some(limit), Some(cost)) = (incumbent, memo.best_cost(group)) {
                if cost > limit {
                    stats.groups_pruned += 1;
                    continue;
                }
            }

            for next in discovered_children {
                if queued.insert(next) {
                    worklist.insert(next);
                }
            }
        }

        memo.choose_all_best_bounded(incumbent);
        memo.validate()?;
        stats.root_cost = memo.best_cost(root);
        Ok(stats)
    }

    pub fn rule_names(&self) -> Vec<&str> {
        self.rules.iter().map(|rule| rule.name()).collect()
    }
}
