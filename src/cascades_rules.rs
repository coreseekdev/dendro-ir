//! Default implementation rules for the memo skeleton.
//!
//! These are deliberately simple: each rule turns a logical operator in a group
//! into one physical alternative with the same children, Any physical
//! properties and a row-based cost.  Real access-path/join rules will replace
//! them once the typed logical expression family lands.

use crate::cascades::{Cascades, Rule, RuleKind};
use crate::memo::{Cost, GroupId, LogicalProperties, Memo, MemoExpr, OpKind, PhysicalProperties};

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

/// Property-driven enforcer: if a group contains a requirement that no physical
/// alternative satisfies, create a new group with a Sort/Exchange enforcer.
pub struct EnforceProperties;

impl Rule for EnforceProperties {
    fn name(&self) -> &str {
        "enforce-ordering-distribution"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Implement
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let requirements: Vec<PhysicalProperties> = memo
            .group(group)
            .exprs
            .iter()
            .filter_map(|expr| memo.expr(*expr).required.clone())
            .collect();
        let mut discovered = Vec::new();
        for required in requirements {
            let satisfied = memo.group(group).exprs.iter().any(|expr| {
                let expression = memo.expr(*expr);
                expression
                    .provided
                    .as_ref()
                    .is_some_and(|provided| provided.satisfies(&required))
            });
            if satisfied {
                continue;
            }
            let logical: LogicalProperties = memo.group(group).logical.clone();
            let enforcer_group = memo.add_group(logical);
            let op = if !required.ordering.is_empty() {
                OpKind::Sort
            } else {
                OpKind::Exchange
            };
            let rows = memo.group(group).logical.cardinality.unwrap_or(1000.0);
            // Exchange pays for moving rows over the network; Sort pays CPU and
            // a spill-sized IO component instead.
            let cost = if op == OpKind::Exchange {
                Cost::new(rows, rows * 0.05, 0.0, rows)
            } else {
                Cost::new(rows, rows * 0.2, rows * 0.1, 0.0)
            };
            memo.add_expr(
                enforcer_group,
                MemoExpr::physical(op, vec![group], required.clone(), cost),
            );
            discovered.push(enforcer_group);
        }
        Ok(discovered)
    }
}

/// Add an index-scan alternative for logical scans that carry an index hint.
/// Payload keys: `index` (presence marks the hint), `selectivity` (default 0.1).
pub struct IndexScan;

impl Rule for IndexScan {
    fn name(&self) -> &str {
        "implement-index-scan"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Implement
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let logical = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Scan && expression.payload.contains_key("index")
        });
        let Some(logical) = logical else {
            return Ok(Vec::new());
        };
        let selectivity = memo
            .expr(logical)
            .payload
            .get("selectivity")
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.1)
            .clamp(0.0, 1.0);
        let rows = memo.group(group).logical.cardinality.unwrap_or(1000.0);
        let scanned = rows * selectivity;
        let cost = Cost::new(rows, scanned, scanned * 0.2, 0.0);
        memo.add_expr(
            group,
            MemoExpr::physical(OpKind::Scan, vec![], PhysicalProperties::any(), cost)
                .with_payload("access", "index"),
        );
        Ok(Vec::new())
    }
}

/// Default rules plus the index-scan alternative.
pub fn with_index_scans() -> Cascades {
    let mut cascades = default_implementation_rules();
    cascades.add_rule(IndexScan);
    cascades
}

pub fn with_enforcement() -> Cascades {
    let mut cascades = default_implementation_rules();
    cascades.add_rule(EnforceProperties);
    cascades
}

/// Normalize Project(Project(x)) into Project(x) with composed column indices.
/// Payload convention: payload["cols"] = comma-separated input column indices.
pub struct ProjectOverProject;

impl Rule for ProjectOverProject {
    fn name(&self) -> &str {
        "normalize-project-over-project"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Normalize
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let outer = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Project
        });
        let Some(outer) = outer else {
            return Ok(Vec::new());
        };
        let outer_children = memo.expr(outer).children.clone();
        if outer_children.len() != 1 {
            return Ok(Vec::new());
        }
        let inner_group = outer_children[0];
        let inner = memo.group(inner_group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Project
        });
        let Some(inner) = inner else {
            return Ok(Vec::new());
        };
        let inner_children = memo.expr(inner).children.clone();
        if inner_children.len() != 1 {
            return Ok(Vec::new());
        }
        let outer_cols = parse_cols(memo.expr(outer).payload.get("cols"))?;
        let inner_cols = parse_cols(memo.expr(inner).payload.get("cols"))?;
        let mut composed = Vec::with_capacity(outer_cols.len());
        for index in outer_cols {
            let mapped = inner_cols
                .get(index as usize)
                .ok_or_else(|| format!("project composition index {index} out of range"))?;
            composed.push(*mapped);
        }
        let logical = memo.group(group).logical.clone();
        let normalized_group = memo.add_group(logical);
        let mut expression = MemoExpr::logical(OpKind::Project, inner_children);
        expression
            .payload
            .insert("cols".to_string(), joined_cols(&composed));
        memo.add_expr(normalized_group, expression);
        Ok(vec![normalized_group])
    }
}

fn parse_cols(value: Option<&String>) -> Result<Vec<u32>, String> {
    let Some(value) = value else {
        return Err("project payload has no cols".to_string());
    };
    if value.is_empty() {
        return Ok(Vec::new());
    }
    value
        .split(',')
        .map(|part| {
            part.parse::<u32>()
                .map_err(|error| format!("invalid project column {part:?}: {error}"))
        })
        .collect()
}

fn joined_cols(cols: &[u32]) -> String {
    cols.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

pub fn with_normalization() -> Cascades {
    let mut cascades = with_enforcement();
    cascades.add_rule(ProjectOverProject);
    cascades.add_rule(FilterOverFilter);
    cascades
}

/// Normalize Filter(Filter(x)) into one Filter with a conjoined predicate.
/// Payload convention: payload["pred"] is the opaque predicate text.
pub struct FilterOverFilter;

impl Rule for FilterOverFilter {
    fn name(&self) -> &str {
        "normalize-filter-over-filter"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Normalize
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let outer = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Filter
        });
        let Some(outer) = outer else {
            return Ok(Vec::new());
        };
        let outer_children = memo.expr(outer).children.clone();
        if outer_children.len() != 1 {
            return Ok(Vec::new());
        }
        let inner_group = outer_children[0];
        let inner = memo.group(inner_group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Filter
        });
        let Some(inner) = inner else {
            return Ok(Vec::new());
        };
        let inner_children = memo.expr(inner).children.clone();
        if inner_children.len() != 1 {
            return Ok(Vec::new());
        }
        let outer_pred = memo
            .expr(outer)
            .payload
            .get("pred")
            .cloned()
            .unwrap_or_default();
        let inner_pred = memo
            .expr(inner)
            .payload
            .get("pred")
            .cloned()
            .unwrap_or_default();
        let combined = if outer_pred.is_empty() {
            inner_pred
        } else if inner_pred.is_empty() {
            outer_pred
        } else {
            format!("({outer_pred}) AND ({inner_pred})")
        };
        let logical = memo.group(group).logical.clone();
        let normalized_group = memo.add_group(logical);
        let mut expression = MemoExpr::logical(OpKind::Filter, inner_children);
        expression.payload.insert("pred".to_string(), combined);
        memo.add_expr(normalized_group, expression);
        Ok(vec![normalized_group])
    }
}

/// Push a Filter into a child Scan by adding a Scan alternative with the
/// predicate attached. Payload convention: Filter/Scan payload["pred"] text.
pub struct FilterIntoScan;

impl Rule for FilterIntoScan {
    fn name(&self) -> &str {
        "normalize-filter-into-scan"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Normalize
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let filter = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Filter
        });
        let Some(filter) = filter else {
            return Ok(Vec::new());
        };
        let children = memo.expr(filter).children.clone();
        if children.len() != 1 {
            return Ok(Vec::new());
        }
        let child = children[0];
        let has_scan = memo.group(child).exprs.iter().any(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Scan
        });
        if !has_scan {
            return Ok(Vec::new());
        }
        let predicate = memo
            .expr(filter)
            .payload
            .get("pred")
            .cloned()
            .unwrap_or_default();
        let logical = memo.group(group).logical.clone();
        let pushed_group = memo.add_group(logical);
        let mut scan = MemoExpr::logical(OpKind::Scan, Vec::new());
        scan.payload.insert("pred".to_string(), predicate);
        memo.add_expr(pushed_group, scan);
        Ok(vec![pushed_group])
    }
}

pub fn with_pushdown() -> Cascades {
    let mut cascades = with_normalization();
    cascades.add_rule(FilterIntoScan);
    cascades
}

/// Join commutativity at the memo level. Payload convention:
/// payload["pairs"] = "left_col,right_col,..."; the new group has swapped
/// child order and reversed key pairs, with a swapped output schema.
pub struct JoinCommute;

impl Rule for JoinCommute {
    fn name(&self) -> &str {
        "explore-join-commute"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Explore
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let join = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical
                && expression.op == OpKind::Join
                && !expression.payload.contains_key("commuted")
        });
        let Some(join) = join else {
            return Ok(Vec::new());
        };
        let children = memo.expr(join).children.clone();
        if children.len() != 2 {
            return Ok(Vec::new());
        }
        let left = children[0];
        let right = children[1];
        let mut columns = memo.group(right).logical.columns.clone();
        columns.extend(memo.group(left).logical.columns.iter().cloned());
        let mut logical = LogicalProperties::new(columns);
        logical.cardinality = memo.group(group).logical.cardinality;
        let swapped_group = memo.add_group(logical);
        let mut expression = MemoExpr::logical(OpKind::Join, vec![right, left]);
        if let Some(pairs) = memo.expr(join).payload.get("pairs") {
            let values: Vec<&str> = pairs.split(',').collect();
            if !values.len().is_multiple_of(2) {
                return Err("join pairs payload must contain left/right pairs".to_string());
            }
            let mut swapped = Vec::with_capacity(values.len());
            for pair in values.chunks(2) {
                swapped.push(pair[1]);
                swapped.push(pair[0]);
            }
            expression
                .payload
                .insert("pairs".to_string(), swapped.join(","));
        }
        expression
            .payload
            .insert("commuted".to_string(), "true".to_string());
        memo.add_expr(swapped_group, expression);
        Ok(vec![swapped_group])
    }
}

pub fn with_exploration() -> Cascades {
    let mut cascades = with_pushdown();
    cascades.add_rule(JoinCommute);
    cascades
}