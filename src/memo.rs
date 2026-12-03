//! Cascades memo skeleton: groups, group expressions, properties and cost.
//!
//! This is the data model for the CockroachDB-style optimizer decision.  It is
//! deliberately independent of the legacy SSA module: a memo group is an
//! equivalence class of logical expressions, and optimization rules populate
//! physical alternatives inside those groups.
//!
//! The first implementation is intentionally small:
//! - groups own logical properties and a list of expression alternatives;
//! - expressions reference child groups, not child expressions;
//! - physical alternatives carry provided properties and a cost;
//! - selecting a group best plan is a deterministic minimum-cost choice.

use std::collections::BTreeMap;

use crate::model::Type;

/// Arena index of a memo group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupId(pub u32);

/// Arena index of a group expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExprId(pub u32);

/// Logical properties shared by every expression in a memo group.
#[derive(Clone, Debug, PartialEq)]
pub struct LogicalProperties {
    /// Output columns, in order.
    pub columns: Vec<Type>,
    /// Estimated cardinality; None means unknown.
    pub cardinality: Option<f64>,
}

impl LogicalProperties {
    pub fn new(columns: Vec<Type>) -> Self {
        Self {
            columns,
            cardinality: None,
        }
    }

    pub fn with_cardinality(mut self, cardinality: f64) -> Self {
        self.cardinality = Some(cardinality);
        self
    }
}

/// A single ordering key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortKey {
    pub column: u32,
    pub descending: bool,
    pub nulls_first: bool,
}

/// Required/provided row distribution.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Distribution {
    #[default]
    Any,
    Single,
    Hash(Vec<u32>),
    Range(Vec<u32>),
    Broadcast,
}

/// Physical execution engine selected for a plan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Engine {
    #[default]
    Auto,
    Row,
    Columnar,
}

/// Physical row layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    Any,
    Row,
    Columnar,
}

/// Physical properties required by a parent or provided by an expression.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhysicalProperties {
    pub ordering: Vec<SortKey>,
    pub distribution: Distribution,
    pub engine: Engine,
    pub layout: Layout,
}

impl PhysicalProperties {
    pub fn any() -> Self {
        Self::default()
    }

    pub fn ordered(keys: Vec<SortKey>) -> Self {
        Self {
            ordering: keys,
            ..Self::default()
        }
    }

    pub fn distributed(distribution: Distribution) -> Self {
        Self {
            distribution,
            ..Self::default()
        }
    }

    /// Does self (provided) satisfy required?
    pub fn satisfies(&self, required: &Self) -> bool {
        ordering_satisfies(&self.ordering, &required.ordering)
            && distribution_satisfies(&self.distribution, &required.distribution)
            && (required.engine == Engine::Auto || self.engine == required.engine)
            && (required.layout == Layout::Any || self.layout == required.layout)
    }
}

/// Prefix ordering: the provided ordering satisfies the required prefix.
pub fn ordering_satisfies(provided: &[SortKey], required: &[SortKey]) -> bool {
    required.len() <= provided.len() && provided[..required.len()] == required[..]
}

/// Distribution satisfaction: Any is satisfied by anything; Single requires a
/// single-partition output; Hash/Range require equal keys.
pub fn distribution_satisfies(provided: &Distribution, required: &Distribution) -> bool {
    match required {
        Distribution::Any => true,
        Distribution::Single => matches!(provided, Distribution::Single),
        Distribution::Broadcast => matches!(provided, Distribution::Broadcast),
        Distribution::Hash(keys) => match provided {
            Distribution::Hash(provided_keys) => provided_keys == keys,
            _ => false,
        },
        Distribution::Range(keys) => match provided {
            Distribution::Range(provided_keys) => provided_keys == keys,
            _ => false,
        },
    }
}

/// Estimated cost of an expression.  All components are additive and in
/// arbitrary units; total is the current comparison key.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cost {
    pub rows: f64,
    pub cpu: f64,
    pub io: f64,
    pub network: f64,
}

impl Cost {
    pub fn new(rows: f64, cpu: f64, io: f64, network: f64) -> Self {
        Self {
            rows,
            cpu,
            io,
            network,
        }
    }

    pub fn total(self) -> f64 {
        self.cpu + self.io + self.network
    }

    /// Additive composition: a parent's cost includes its children's cost.
    pub fn plus(self, other: Self) -> Self {
        Self {
            rows: self.rows.max(other.rows),
            cpu: self.cpu + other.cpu,
            io: self.io + other.io,
            network: self.network + other.network,
        }
    }
}

/// Operator tag for the memo skeleton.  Payloads are intentionally opaque for
/// now; typed payloads will be generated from the logical expression family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    Scan,
    Filter,
    PolicyFilter,
    Project,
    Join,
    SemiJoin,
    SetOp,
    Distinct,
    Window,
    Aggregate,
    Sort,
    Limit,
    Exchange,
    RemoteScan,
    Result,
    DmlInsert,
    DmlUpdate,
    DmlDelete,
    DmlMerge,
    IoLoad,
    IoExport,
}

/// One alternative inside a memo group.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoExpr {
    pub op: OpKind,
    /// Child groups, not child expressions.
    pub children: Vec<GroupId>,
    /// true if this is a physical implementation.
    pub physical: bool,
    /// Required physical properties requested by the parent.
    pub required: Option<PhysicalProperties>,
    /// Properties provided by this expression.
    pub provided: Option<PhysicalProperties>,
    /// Cost when this is a physical alternative.
    pub cost: Option<Cost>,
    /// Opaque payload for the skeleton (table, index, keys, etc.).
    pub payload: BTreeMap<String, String>,
}

impl MemoExpr {
    pub fn logical(op: OpKind, children: Vec<GroupId>) -> Self {
        Self {
            op,
            children,
            physical: false,
            required: None,
            provided: None,
            cost: None,
            payload: BTreeMap::new(),
        }
    }

    pub fn physical(
        op: OpKind,
        children: Vec<GroupId>,
        provided: PhysicalProperties,
        cost: Cost,
    ) -> Self {
        Self {
            op,
            children,
            physical: true,
            required: None,
            provided: Some(provided),
            cost: Some(cost),
            payload: BTreeMap::new(),
        }
    }

    pub fn with_required(mut self, required: PhysicalProperties) -> Self {
        self.required = Some(required);
        self
    }

    pub fn with_payload(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.payload.insert(key.into(), value.into());
        self
    }
}

/// A memo group: all logically equivalent expressions plus their properties.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub logical: LogicalProperties,
    pub exprs: Vec<ExprId>,
    pub best: Option<ExprId>,
}

/// Memo arenas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Memo {
    groups: Vec<Group>,
    exprs: Vec<MemoExpr>,
}

impl Memo {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_group(&mut self, logical: LogicalProperties) -> GroupId {
        let id = GroupId(self.groups.len() as u32);
        self.groups.push(Group {
            logical,
            exprs: Vec::new(),
            best: None,
        });
        id
    }

    /// Add an expression to a group.  Identical expressions in the same group
    /// are deduplicated and the existing id is returned.
    pub fn add_expr(&mut self, group: GroupId, expr: MemoExpr) -> ExprId {
        let group_index = group.0 as usize;
        if let Some(&existing) = self.groups[group_index]
            .exprs
            .iter()
            .find(|&&id| self.exprs[id.0 as usize] == expr)
        {
            return existing;
        }
        let id = ExprId(self.exprs.len() as u32);
        self.exprs.push(expr);
        self.groups[group_index].exprs.push(id);
        id
    }

    /// Cost of one expression including the chosen best plan of every child
    /// group.  Returns None while a child is still unimplemented.
    pub fn expr_total_cost(&self, expr: ExprId) -> Option<f64> {
        let expression = &self.exprs[expr.0 as usize];
        let own = expression.cost?.total();
        let mut total = own;
        for child in &expression.children {
            total += self.best_cost(*child)?;
        }
        Some(total)
    }

    /// Choose the cheapest physical expression in group, if any.  Comparison is
    /// on the whole subtree cost so a cheap operator over an expensive child
    /// does not win by accident.  `bound` prunes candidates that already exceed
    /// a branch-and-bound budget.
    pub fn choose_best_bounded(&mut self, group: GroupId, bound: Option<f64>) -> Option<ExprId> {
        let group_index = group.0 as usize;
        let mut cheapest: Option<(f64, ExprId)> = None;
        let mut within: Option<(f64, ExprId)> = None;
        for id in self.groups[group_index].exprs.clone() {
            let expression = &self.exprs[id.0 as usize];
            if !expression.physical || expression.cost.is_none() {
                continue;
            }
            let Some(total) = self.expr_total_cost(id) else {
                continue;
            };
            if cheapest.is_none_or(|(current, _)| total < current) {
                cheapest = Some((total, id));
            }
            if bound.is_none_or(|limit| total <= limit)
                && within.is_none_or(|(current, _)| total < current)
            {
                within = Some((total, id));
            }
        }
        // Prefer an under-budget alternative; when every alternative is over
        // budget still keep the cheapest one so the memo stays well formed and
        // the caller can report the real cost it reached.
        let chosen = within.or(cheapest).map(|(_, id)| id);
        self.groups[group_index].best = chosen;
        chosen
    }

    pub fn choose_best(&mut self, group: GroupId) -> Option<ExprId> {
        self.choose_best_bounded(group, None)
    }

    /// Choose the cheapest physical expression in every group.  Groups are
    /// visited until no choice changes, so arbitrary child ordering converges.
    pub fn choose_all_best(&mut self) {
        self.choose_all_best_bounded(None);
    }

    pub fn choose_all_best_bounded(&mut self, bound: Option<f64>) {
        for _ in 0..=self.groups.len() {
            let mut changed = false;
            for index in (0..self.groups.len()).rev() {
                let group = GroupId(index as u32);
                let previous = self.groups[index].best;
                let next = self.choose_best_bounded(group, bound);
                if next != previous {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// Total cost of the chosen plan for this group (subtree included).
    pub fn best_cost(&self, group: GroupId) -> Option<f64> {
        self.groups[group.0 as usize]
            .best
            .and_then(|best| self.expr_total_cost(best))
    }

    pub fn group(&self, id: GroupId) -> &Group {
        &self.groups[id.0 as usize]
    }

    pub fn group_mut(&mut self, id: GroupId) -> &mut Group {
        &mut self.groups[id.0 as usize]
    }

    pub fn expr(&self, id: ExprId) -> &MemoExpr {
        &self.exprs[id.0 as usize]
    }

    pub fn expr_mut(&mut self, id: ExprId) -> &mut MemoExpr {
        &mut self.exprs[id.0 as usize]
    }

    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    pub fn expr_count(&self) -> usize {
        self.exprs.len()
    }

    /// Structural sanity check used by tests and rule guards.
    pub fn validate(&self) -> Result<(), String> {
        for (group_index, group) in self.groups.iter().enumerate() {
            for &expr in &group.exprs {
                let expression = self
                    .exprs
                    .get(expr.0 as usize)
                    .ok_or_else(|| format!("group {group_index}: expression {expr:?} missing"))?;
                for child in &expression.children {
                    if child.0 as usize >= self.groups.len() {
                        return Err(format!(
                            "group {group_index}: expression {expr:?} references missing child {child:?}"
                        ));
                    }
                }
            }
            if let Some(best) = group.best {
                if !group.exprs.contains(&best) {
                    return Err(format!("group {group_index}: best {best:?} not in group"));
                }
            }
        }
        Ok(())
    }
}
