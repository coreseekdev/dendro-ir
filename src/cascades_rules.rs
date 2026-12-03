//! Default implementation rules for the memo skeleton.
//!
//! These are deliberately simple: each rule turns a logical operator in a group
//! into one physical alternative with the same children, Any physical
//! properties and a row-based cost.  Real access-path/join rules will replace
//! them once the typed logical expression family lands.

use crate::cascades::{Cascades, Rule, RuleKind};
use crate::cost::CostModel;
use crate::memo::{Cost, GroupId, LogicalProperties, Memo, MemoExpr, OpKind, PhysicalProperties};

/// Implement one logical operator kind as a physical alternative.
pub struct Implement {
    name: &'static str,
    op: OpKind,
    cpu_per_row: f64,
    io_per_row: f64,
    /// When set, row counts come from catalog statistics and the model's
    /// coefficients replace the per-rule constants.
    model: Option<CostModel>,
}

impl Implement {
    pub fn new(name: &'static str, op: OpKind, cpu_per_row: f64, io_per_row: f64) -> Self {
        Self {
            name,
            op,
            cpu_per_row,
            io_per_row,
            model: None,
        }
    }

    /// Cost this rule from catalog statistics instead of the per-rule constants.
    pub fn with_model(mut self, model: CostModel) -> Self {
        self.model = Some(model);
        self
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

    pub fn semi_join() -> Self {
        Self::new("implement-semi-join", OpKind::SemiJoin, 1.0, 0.2)
    }

    pub fn setop() -> Self {
        Self::new("implement-setop", OpKind::SetOp, 0.8, 0.4)
    }

    pub fn distinct() -> Self {
        Self::new("implement-distinct", OpKind::Distinct, 0.4, 0.0)
    }

    pub fn window() -> Self {
        Self::new("implement-window", OpKind::Window, 0.6, 0.1)
    }
}

impl Implement {
    fn model_cost(&self, model: &CostModel, rows: f64) -> Cost {
        match self.op {
            OpKind::Scan => model.scan_cost(rows),
            OpKind::Join => model.operator_cost(model.join_cpu_per_row, model.join_io_per_row, rows),
            OpKind::Aggregate => model.operator_cost(model.aggregate_cpu_per_row, 0.0, rows),
            OpKind::Sort => model.sort_cost(rows),
            OpKind::Limit => model.operator_cost(model.limit_cpu_per_row, 0.0, rows),
            OpKind::Filter | OpKind::PolicyFilter => {
                model.operator_cost(model.filter_cpu_per_row, 0.0, rows)
            }
            _ => model.operator_cost(self.cpu_per_row, self.io_per_row, rows),
        }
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
        // Every logical expression of this kind gets its own physical
        // alternative: pruning/limit rules add marked scans to the same group.
        let logicals: Vec<_> = memo
            .group(group)
            .exprs
            .iter()
            .copied()
            .filter(|expr| {
                let expression = memo.expr(*expr);
                !expression.physical && expression.op == self.op
            })
            .collect();
        if logicals.is_empty() {
            return Ok(Vec::new());
        }
        let cardinality = memo.group(group).logical.cardinality;
        let mut discovered = Vec::new();
        for logical in logicals {
            let children = memo.expr(logical).children.clone();
            let payload = memo.expr(logical).payload.clone();
            let mut rows = self
                .model
                .as_ref()
                .and_then(|model| {
                    payload
                        .get("table")
                        .and_then(|table| model.table_rows(table))
                })
                .or(cardinality)
                .unwrap_or(1000.0);
            if let Some(limit) = payload.get("limit").and_then(|value| value.parse::<f64>().ok()) {
                rows = rows.min(limit);
            }
            let io_factor = match (payload.get("columns"), payload.get("width")) {
                (Some(columns), Some(width)) => {
                    let kept = columns.split(',').filter(|part| !part.is_empty()).count() as f64;
                    let total = width.parse::<f64>().unwrap_or(1.0).max(1.0);
                    (kept / total).clamp(0.0, 1.0)
                }
                _ => 1.0,
            };
            // Join output is estimated from both inputs when statistics exist.
            if self.op == OpKind::Join {
                if let (Some(model), 2) = (&self.model, children.len()) {
                    let left = memo.group(children[0]).logical.cardinality.unwrap_or(rows);
                    let right = memo.group(children[1]).logical.cardinality.unwrap_or(rows);
                    rows = model.estimate_join_rows(left, right, 0, 0);
                }
            }
            let cost = match &self.model {
                Some(model) => {
                    let mut cost = self.model_cost(model, rows);
                    cost.io *= io_factor;
                    cost
                }
                None => {
                    Cost::new(rows, rows * self.cpu_per_row, rows * self.io_per_row * io_factor, 0.0)
                }
            };
            memo.add_expr(
                group,
                MemoExpr::physical(self.op, children.clone(), PhysicalProperties::any(), cost),
            );
            discovered.extend(children);
        }
        Ok(discovered)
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

/// Push a projection's column list into the scan that feeds it (G8).
/// Payload convention: `cols` on the project, `width` on the scan.
pub struct PruneColumns;

impl Rule for PruneColumns {
    fn name(&self) -> &str {
        "prune-columns"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Normalize
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let project = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Project
        });
        let Some(project) = project else {
            return Ok(Vec::new());
        };
        let Some(columns) = memo.expr(project).payload.get("cols").cloned() else {
            return Ok(Vec::new());
        };
        let children = memo.expr(project).children.clone();
        let Some(&scan_group) = children.first() else {
            return Ok(Vec::new());
        };
        let already = memo.group(scan_group).exprs.iter().any(|expr| {
            memo.expr(*expr).payload.get("columns") == Some(&columns)
        });
        if already {
            return Ok(Vec::new());
        }
        let scan = memo.group(scan_group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Scan
        });
        let Some(scan) = scan else {
            return Ok(Vec::new());
        };
        let width = memo
            .expr(scan)
            .payload
            .get("width")
            .cloned()
            .unwrap_or_else(|| columns.split(',').filter(|p| !p.is_empty()).count().to_string());
        let mut pruned = memo.expr(scan).clone();
        pruned.payload.insert("columns".to_string(), columns);
        pruned.payload.insert("width".to_string(), width);
        memo.add_expr(scan_group, pruned);
        Ok(vec![scan_group])
    }
}

/// Push a limit into the scan feeding it (G8 continuation).
pub struct LimitPushdown;

impl Rule for LimitPushdown {
    fn name(&self) -> &str {
        "limit-into-scan"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Normalize
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let limit = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Limit
        });
        let Some(limit) = limit else {
            return Ok(Vec::new());
        };
        let Some(value) = memo.expr(limit).payload.get("limit").cloned() else {
            return Ok(Vec::new());
        };
        let children = memo.expr(limit).children.clone();
        let Some(&scan_group) = children.first() else {
            return Ok(Vec::new());
        };
        let scan = memo.group(scan_group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Scan
        });
        let Some(scan) = scan else {
            return Ok(Vec::new());
        };
        if memo.expr(scan).payload.get("limit") == Some(&value) {
            return Ok(Vec::new());
        }
        let mut pushed = memo.expr(scan).clone();
        pushed.payload.insert("limit".to_string(), value);
        memo.add_expr(scan_group, pushed);
        Ok(vec![scan_group])
    }
}

/// Default rules plus column pruning and limit pushdown.
pub fn with_pruning() -> Cascades {
    let mut cascades = default_implementation_rules();
    cascades.add_rule(PruneColumns);
    cascades.add_rule(LimitPushdown);
    cascades
}

/// Rewrite `Filter(exists subquery)` into `SemiJoin(outer, subquery)`.
///
/// Payload convention: a logical filter carries `exists` (subquery group id)
/// or `in_subquery` (same).  The rule adds the semi-join alternative to the
/// same group instead of executing the subquery per row.
pub struct DecorrelateExists;

impl Rule for DecorrelateExists {
    fn name(&self) -> &str {
        "decorrelate-exists"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Normalize
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let filter = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical
                && expression.op == OpKind::Filter
                && (expression.payload.contains_key("exists")
                    || expression.payload.contains_key("in_subquery"))
        });
        let Some(filter) = filter else {
            return Ok(Vec::new());
        };
        let payload = memo.expr(filter).payload.clone();
        let subquery = payload
            .get("exists")
            .or_else(|| payload.get("in_subquery"))
            .ok_or_else(|| "decorrelate: missing subquery group".to_string())?
            .parse::<u32>()
            .map_err(|error| format!("decorrelate: bad subquery group: {error}"))?;
        let subquery = GroupId(subquery);
        if subquery.0 as usize >= memo.group_count() {
            return Err(format!("decorrelate: missing group {subquery:?}"));
        }
        let children = memo.expr(filter).children.clone();
        let Some(&outer) = children.first() else {
            return Err("decorrelate: filter has no input".to_string());
        };
        let already = memo.group(group).exprs.iter().any(|expr| {
            let expression = memo.expr(*expr);
            expression.op == OpKind::SemiJoin
                && expression.children == vec![outer, subquery]
        });
        if already {
            return Ok(Vec::new());
        }
        memo.add_expr(
            group,
            MemoExpr::logical(OpKind::SemiJoin, vec![outer, subquery])
                .with_payload("decorrelated", "exists"),
        );
        Ok(vec![outer, subquery])
    }
}

/// Default rules plus decorrelation and the relational implementations.
pub fn with_decorrelation() -> Cascades {
    let mut cascades = with_relational_rules();
    cascades.add_rule(DecorrelateExists);
    cascades
}

/// Rewrite `Limit(Project(x))` into `Project(Limit(x))` so the limit can sit
/// closer to the scan.
pub struct LimitOverProject;

impl Rule for LimitOverProject {
    fn name(&self) -> &str {
        "limit-over-project"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Normalize
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let limit = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Limit && expression.children.len() == 1
        });
        let Some(limit) = limit else {
            return Ok(Vec::new());
        };
        let project_group = memo.expr(limit).children[0];
        let project = memo.group(project_group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Project && expression.children.len() == 1
        });
        let Some(project) = project else {
            return Ok(Vec::new());
        };
        let source = memo.expr(project).children[0];
        let already = memo.group(group).exprs.iter().any(|expr| {
            let expression = memo.expr(*expr);
            expression.op == OpKind::Project && expression.children.len() == 1
        });
        if already {
            return Ok(Vec::new());
        }
        let logical = memo.group(source).logical.clone();
        let inner = memo.add_group(logical);
        let mut lowered_limit = MemoExpr::logical(OpKind::Limit, vec![source]);
        lowered_limit.payload = memo.expr(limit).payload.clone();
        memo.add_expr(inner, lowered_limit);
        let mut lifted = MemoExpr::logical(OpKind::Project, vec![inner]);
        lifted.payload = memo.expr(project).payload.clone();
        memo.add_expr(group, lifted);
        Ok(vec![inner])
    }
}

/// `Join(Join(x, y), z)` also gets the `Join(x, Join(y, z))` shape.
pub struct JoinAssociate;

impl Rule for JoinAssociate {
    fn name(&self) -> &str {
        "join-associate"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Explore
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let join = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Join && expression.children.len() == 2
        });
        let Some(join) = join else {
            return Ok(Vec::new());
        };
        let children = memo.expr(join).children.clone();
        let (left, right) = (children[0], children[1]);
        let inner = memo.group(left).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Join && expression.children.len() == 2
        });
        let Some(inner) = inner else {
            return Ok(Vec::new());
        };
        let inner_children = memo.expr(inner).children.clone();
        let (x, y) = (inner_children[0], inner_children[1]);
        let already = memo.group(group).exprs.iter().any(|expr| {
            let expression = memo.expr(*expr);
            expression.op == OpKind::Join && expression.children.len() == 2 && expression.children[0] == x
        });
        if already {
            return Ok(Vec::new());
        }
        let logical = memo.group(right).logical.clone();
        let tail = memo.add_group(logical);
        memo.add_expr(tail, MemoExpr::logical(OpKind::Join, vec![y, right]));
        memo.add_expr(group, MemoExpr::logical(OpKind::Join, vec![x, tail]));
        Ok(vec![tail])
    }
}

/// Push a filter below an aggregate when the predicate only references group
/// keys.  The filter carries `keys_only=1`, set by the binder once it has
/// proven that property.
pub struct AggregatePushdown;

impl Rule for AggregatePushdown {
    fn name(&self) -> &str {
        "aggregate-pushdown"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Normalize
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let aggregate = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Aggregate && expression.children.len() == 1
        });
        let Some(aggregate) = aggregate else {
            return Ok(Vec::new());
        };
        let filter_group = memo.expr(aggregate).children[0];
        let filter = memo.group(filter_group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical
                && expression.op == OpKind::Filter
                && expression.children.len() == 1
                && expression.payload.get("keys_only").map(String::as_str) == Some("1")
        });
        let Some(filter) = filter else {
            return Ok(Vec::new());
        };
        if memo.group(group).exprs.iter().any(|expr| {
            memo.expr(*expr).payload.get("pushed").map(String::as_str) == Some("1")
        }) {
            return Ok(Vec::new());
        }
        let source = memo.expr(filter).children[0];
        let logical = memo.group(source).logical.clone();
        let pushed_filter = memo.add_group(logical);
        let mut filter_expr = MemoExpr::logical(OpKind::Filter, vec![source]);
        filter_expr.payload = memo.expr(filter).payload.clone();
        memo.add_expr(pushed_filter, filter_expr);
        let mut pushed = MemoExpr::logical(OpKind::Aggregate, vec![pushed_filter]);
        pushed.payload = memo.expr(aggregate).payload.clone();
        pushed.payload.insert("pushed".to_string(), "1".to_string());
        memo.add_expr(group, pushed);
        Ok(vec![pushed_filter])
    }
}

/// Default rules plus limit-over-project and join association.
pub fn with_reorder_rules() -> Cascades {
    let mut cascades = default_implementation_rules();
    cascades.add_rule(LimitOverProject);
    cascades.add_rule(JoinAssociate);
    cascades.add_rule(AggregatePushdown);
    cascades
}

/// Property-driven enforcer: if a group contains a requirement that no physical
/// alternative satisfies, create a new group with a Sort/Exchange enforcer.
pub struct EnforceProperties {
    model: Option<CostModel>,
}

impl EnforceProperties {
    pub fn new() -> Self {
        Self { model: None }
    }

    pub fn with_model(mut self, model: CostModel) -> Self {
        self.model = Some(model);
        self
    }
}

impl Default for EnforceProperties {
    fn default() -> Self {
        Self::new()
    }
}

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
            let cost = match &self.model {
                Some(model) if op == OpKind::Exchange => model.exchange_cost(rows),
                Some(model) => model.sort_cost(rows),
                None if op == OpKind::Exchange => Cost::new(rows, rows * 0.05, 0.0, rows),
                None => Cost::new(rows, rows * 0.2, rows * 0.1, 0.0),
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
pub struct IndexScan {
    model: Option<CostModel>,
}

impl IndexScan {
    pub fn new() -> Self {
        Self { model: None }
    }

    pub fn with_model(mut self, model: CostModel) -> Self {
        self.model = Some(model);
        self
    }
}

impl Default for IndexScan {
    fn default() -> Self {
        Self::new()
    }
}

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
        let payload = memo.expr(logical).payload.clone();
        let table = payload.get("table").cloned();
        let column = payload.get("index").cloned();
        // NDV from statistics wins; an explicit payload selectivity is the
        // next best hint; otherwise the model default applies.
        let selectivity = self
            .model
            .as_ref()
            .and_then(|model| {
                let table = table.as_deref()?;
                let column = column.as_deref()?;
                model.table_stats(table)?;
                Some(model.equality_selectivity(table, column))
            })
            .or_else(|| {
                payload
                    .get("selectivity")
                    .and_then(|value| value.parse::<f64>().ok())
            })
            .unwrap_or(
                0.1,
            )
            .clamp(0.0, 1.0);
        let rows = self
            .model
            .as_ref()
            .and_then(|model| table.as_deref().and_then(|t| model.table_rows(t)))
            .or_else(|| memo.group(group).logical.cardinality)
            .unwrap_or(1000.0);
        let cost = match &self.model {
            Some(model) => model.index_scan_cost(rows, selectivity),
            None => {
                let scanned = rows * selectivity;
                Cost::new(rows, scanned, scanned * 0.2, 0.0)
            }
        };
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
    cascades.add_rule(IndexScan::new());
    cascades
}

/// One physical join algorithm: same logical join, different cost profile and
/// a payload marker so the chosen algorithm is visible in the plan.
pub struct JoinAlgorithm {
    name: &'static str,
    algorithm: &'static str,
    cpu_per_row: f64,
    io_per_row: f64,
    model: Option<CostModel>,
}

impl JoinAlgorithm {
    pub fn new(name: &'static str, algorithm: &'static str, cpu_per_row: f64, io_per_row: f64) -> Self {
        Self {
            name,
            algorithm,
            cpu_per_row,
            io_per_row,
            model: None,
        }
    }

    pub fn hash() -> Self {
        Self::new("join-hash", "hash", 2.0, 0.5)
    }

    pub fn merge() -> Self {
        Self::new("join-merge", "merge", 1.2, 0.3)
    }

    pub fn nested_loop() -> Self {
        Self::new("join-nested-loop", "nested_loop", 5.0, 1.0)
    }

    pub fn with_model(mut self, model: CostModel) -> Self {
        self.model = Some(model);
        self
    }
}

impl Rule for JoinAlgorithm {
    fn name(&self) -> &str {
        self.name
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Implement
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        let logical = memo.group(group).exprs.iter().copied().find(|expr| {
            let expression = memo.expr(*expr);
            !expression.physical && expression.op == OpKind::Join
        });
        let Some(logical) = logical else {
            return Ok(Vec::new());
        };
        let children = memo.expr(logical).children.clone();
        let rows = memo.group(group).logical.cardinality.unwrap_or(1000.0);
        let cost = match &self.model {
            Some(model) => model.operator_cost(self.cpu_per_row, self.io_per_row, rows),
            None => Cost::new(rows, rows * self.cpu_per_row, rows * self.io_per_row, 0.0),
        };
        memo.add_expr(
            group,
            MemoExpr::physical(OpKind::Join, children.clone(), PhysicalProperties::any(), cost)
                .with_payload("algorithm", self.algorithm),
        );
        Ok(children)
    }
}

/// Default rules plus join algorithms and the remaining relational operators.
pub fn with_relational_rules() -> Cascades {
    let mut cascades = default_implementation_rules();
    cascades.add_rule(JoinAlgorithm::hash());
    cascades.add_rule(JoinAlgorithm::merge());
    cascades.add_rule(JoinAlgorithm::nested_loop());
    cascades.add_rule(Implement::semi_join());
    cascades.add_rule(Implement::setop());
    cascades.add_rule(Implement::distinct());
    cascades.add_rule(Implement::window());
    cascades
}

/// Rule set whose costs come from catalog statistics (G4).
pub fn with_cost_model(model: CostModel) -> Cascades {
    let mut cascades = Cascades::new();
    for rule in [
        Implement::scan().with_model(model.clone()),
        Implement::filter().with_model(model.clone()),
        Implement::policy_filter().with_model(model.clone()),
        Implement::project().with_model(model.clone()),
        Implement::join().with_model(model.clone()),
        Implement::aggregate().with_model(model.clone()),
        Implement::sort().with_model(model.clone()),
        Implement::limit().with_model(model.clone()),
    ] {
        cascades.add_rule(rule);
    }
    cascades.add_rule(IndexScan::new().with_model(model.clone()));
    cascades.add_rule(EnforceProperties::new().with_model(model));
    cascades
}

pub fn with_enforcement() -> Cascades {
    let mut cascades = default_implementation_rules();
    cascades.add_rule(EnforceProperties::new());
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