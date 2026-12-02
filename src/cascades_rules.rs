//! Default implementation rules for the memo skeleton.
//!
//! These are deliberately simple: each rule turns a logical operator in a group
//! into one physical alternative with the same children, Any physical
//! properties and a row-based cost.  Real access-path/join rules will replace
//! them once the typed logical expression family lands.

use crate::cascades::{Cascades, Rule, RuleKind};
use crate::memo::{Cost, GroupId, Memo, MemoExpr, OpKind, PhysicalProperties};

/// Implement one logical operator kind as a physical alternative.
pub struct Implement {
    name: &'static str,
    op: OpKind,
    cpu_per_row: f64,
    io_per_row: f64,
}

impl Implement {
    pub fn new(name: &'static str, op: OpKind, cpu_per_row: f64, io_per_row: f64) -> Self {
        Self {
            name,
            op,
            cpu_per_row,
            io_per_row,
        }
    }

    pub fn scan() -> Self {
        Self::new("implement-scan", OpKind::Scan, 1.0, 1.0)
    }

    pub fn filter() -> Self {
        Self::new("implement-filter", OpKind::Filter, 0.1, 0.0)
    }

    pub fn policy_filter() -> Self {
        Self::new("implement-policy-filter", OpKind::PolicyFilter, 0.1, 0.0)
    }

    pub fn project() -> Self {
        Self::new("implement-project", OpKind::Project, 0.05, 0.0)
    }

    pub fn join() -> Self {
        Self::new("implement-join", OpKind::Join, 2.0, 0.5)
    }

    pub fn aggregate() -> Self {
        Self::new("implement-aggregate", OpKind::Aggregate, 0.5, 0.0)
    }

    pub fn sort() -> Self {
        Self::new("implement-sort", OpKind::Sort, 0.2, 0.1)
    }

    pub fn limit() -> Self {
        Self::new("implement-limit", OpKind::Limit, 0.01, 0.0)
    }
}

impl Rule for Implement {
    fn name(&self) -> &str {
        self.name
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Implement
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let logical = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == self.op
        });
        let Some(logical) = logical else {
            return Ok(Vec::new());
        };
        let children = memo.expr(logical).children.clone();
        let rows = memo.group(group).logical.cardinality.unwrap_or(1000.0);
        let cost = Cost::new(rows, rows * self.cpu_per_row, rows * self.io_per_row, 0.0);
        memo.add_expr(
            group,
            MemoExpr::physical(self.op, children.clone(), PhysicalProperties::any(), cost),
        );
        Ok(children)
    }
}

/// A small default implementation rule set for development and tests.
pub fn default_implementation_rules() -> Cascades {
    let mut cascades = Cascades::new();
    for rule in [
        Implement::scan(),
        Implement::filter(),
        Implement::policy_filter(),
        Implement::project(),
        Implement::join(),
        Implement::aggregate(),
        Implement::sort(),
        Implement::limit(),
    ] {
        cascades.add_rule(rule);
    }
    cascades
}
