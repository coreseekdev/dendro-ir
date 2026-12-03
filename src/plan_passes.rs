//! Plan-level rewrites that are cheaper after lowering than inside the memo.

use std::collections::BTreeMap;

use crate::exec_plan::{ExecOp, ExecutionPlan, Fragment, Operator, OperatorId, PortRef};
use crate::memo::ordering_satisfies;

/// Drop a Sort whose input already provides a satisfying ordering.
///
/// Returns how many sorts were removed.  Consumers are rewired to the sort's
/// input; operator ids are renumbered so the fragment stays topological.
pub fn eliminate_redundant_sorts(plan: &mut ExecutionPlan) -> Result<usize, String> {
    let mut removed = 0usize;
    for fragment in &mut plan.fragments {
        while let Some(target) = find_redundant_sort(fragment)? {
            remove_operator(fragment, target)?;
            removed += 1;
        }
    }
    plan.validate()?;
    Ok(removed)
}

fn find_redundant_sort(fragment: &Fragment) -> Result<Option<OperatorId>, String> {
    for operator in &fragment.operators {
        if !matches!(operator.op, ExecOp::Sort) {
            continue;
        }
        let required = operator
            .properties
            .as_ref()
            .map(|properties| properties.ordering.clone())
            .unwrap_or_default();
        if required.is_empty() {
            continue;
        }
        let Some(input) = operator.inputs.first() else {
            continue;
        };
        let source = fragment.operator(input.operator);
        let provided = source
            .properties
            .as_ref()
            .map(|properties| properties.ordering.as_slice())
            .unwrap_or(&[]);
        if ordering_satisfies(provided, &required) {
            return Ok(Some(operator.id));
        }
    }
    Ok(None)
}

/// Remove one operator and rewire its consumers to its single input.
fn remove_operator(fragment: &mut Fragment, target: OperatorId) -> Result<(), String> {
    let operator = fragment
        .operators
        .get(target.0 as usize)
        .ok_or_else(|| format!("pass: operator {target:?} is missing"))?;
    let input = operator
        .inputs
        .first()
        .copied()
        .ok_or_else(|| format!("pass: operator {target:?} has no input"))?;

    let mut operators = Vec::with_capacity(fragment.operators.len() - 1);
    for operator in &fragment.operators {
        if operator.id == target {
            continue;
        }
        let mut next = operator.clone();
        for port in &mut next.inputs {
            if port.operator == target {
                *port = input;
            }
        }
        operators.push(next);
    }
    renumber(fragment, operators);
    Ok(())
}

fn renumber(fragment: &mut Fragment, mut operators: Vec<Operator>) {
    let mut mapping = BTreeMap::new();
    for (index, operator) in operators.iter().enumerate() {
        mapping.insert(operator.id, OperatorId(index as u32));
    }
    for operator in &mut operators {
        operator.inputs = operator
            .inputs
            .iter()
            .map(|port| PortRef::new(mapping[&port.operator], port.port))
            .collect();
        operator.id = mapping[&operator.id];
        operator.outputs = vec![PortRef::new(operator.id, 0)];
    }
    fragment.operators = operators;
    fragment.sources = fragment
        .sources
        .iter()
        .filter_map(|id| mapping.get(id).copied())
        .collect();
    fragment.sinks = fragment
        .sinks
        .iter()
        .filter_map(|id| mapping.get(id).copied())
        .collect();
    for exchange in &mut fragment.exchanges {
        if let Some(id) = mapping.get(&exchange.source) {
            exchange.source = *id;
        }
        if let Some(id) = mapping.get(&exchange.target) {
            exchange.target = *id;
        }
    }
}
