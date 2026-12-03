//! Lockfile for the two `std` dialect definitions while they are merged.
//!
//! G1 decision: `tools/tblgen/std.td` (rendered into `schema_std_gen`) becomes
//! the single source of truth.  `ops/std.td` still drives execution/verify, so
//! until the merge completes these lists pin the exact divergence.  Adding or
//! removing an op on either side without updating this file fails the test,
//! which is what stops the merge from deleting functionality by accident.

use std::collections::BTreeSet;

/// Ops that exist only in the execution table (`ops/*.td` -> `ops_gen`).
const EXECUTION_ONLY: &[&str] = &[
    // Superseded by the tblgen expression model (D3):
    //   std.column -> std.field (ColId)
    //   std.binary/std.unary -> std.arith/std.compare/std.logic/std.not/std.concat
    //   std.const -> std.literal/std.bool_literal
    "std.binary",
    "std.column",
    "std.const",
    "std.unary",
];

/// Ops that exist only in the tblgen table (`tools/tblgen/std.td`).
const TBLGEN_ONLY: &[&str] = &[
    "std.arith",
    "std.bool_literal",
    "std.compare",
    "std.concat",
    "std.delete",
    "std.field",
    "std.insert",
    "std.logic",
    "std.not",
    "std.recursive_cte",
    "std.subquery",
    "std.table",
    "std.update",
];

/// Shared ops whose port counts still differ: (name, execution, tblgen).
/// `std.cte` carries its body as operands today and as a region in tblgen.
const SHAPE_MISMATCHES: &[(&str, usize, usize)] = &[("std.cte", 2, 0)];

fn names(table: &[dendro_ir::ops::OpInfo]) -> BTreeSet<String> {
    table
        .iter()
        .map(|op| op.name.to_string())
        .filter(|name| name.starts_with("std."))
        .collect()
}

fn find<'a>(table: &'a [dendro_ir::ops::OpInfo], name: &str) -> &'a dendro_ir::ops::OpInfo {
    table
        .iter()
        .find(|op| op.name == name)
        .expect("op is present in the table under test")
}

#[test]
fn std_dialects_diverge_by_a_locked_set() {
    let execution = names(dendro_ir::ops::ops());
    let tblgen = names(dendro_ir::schema_std_gen::OPS);

    let only_execution: Vec<String> = execution.difference(&tblgen).cloned().collect();
    let only_tblgen: Vec<String> = tblgen.difference(&execution).cloned().collect();

    let expected_execution: Vec<String> = EXECUTION_ONLY.iter().map(|s| s.to_string()).collect();
    let expected_tblgen: Vec<String> = TBLGEN_ONLY.iter().map(|s| s.to_string()).collect();

    assert_eq!(
        only_execution, expected_execution,
        "execution-only std ops changed; update EXECUTION_ONLY when merging"
    );
    assert_eq!(
        only_tblgen, expected_tblgen,
        "tblgen-only std ops changed; update TBLGEN_ONLY when merging"
    );
}

#[test]
fn shared_ops_with_diverging_ports_are_locked() {
    let execution = names(dendro_ir::ops::ops());
    let tblgen = names(dendro_ir::schema_std_gen::OPS);
    let mut mismatches: Vec<(String, usize, usize)> = Vec::new();
    for name in execution.intersection(&tblgen) {
        let left = find(dendro_ir::ops::ops(), name);
        let right = find(dendro_ir::schema_std_gen::OPS, name);
        if left.operands.len() != right.operands.len() || left.results.len() != right.results.len()
        {
            mismatches.push((name.clone(), left.operands.len(), right.operands.len()));
        }
    }
    mismatches.sort();
    let expected: Vec<(String, usize, usize)> = SHAPE_MISMATCHES
        .iter()
        .map(|(name, left, right)| ((*name).to_string(), *left, *right))
        .collect();
    assert_eq!(
        mismatches, expected,
        "shared std ops changed port shape; reconcile cte regions instead of deleting"
    );
}

#[test]
fn every_tblgen_std_op_resolves_through_lookup() {
    for op in dendro_ir::schema_std_gen::OPS {
        assert!(
            dendro_ir::ops::lookup_op(op.name).is_some(),
            "{} must resolve via lookup_op",
            op.name
        );
    }
}

#[test]
fn legacy_only_ops_still_resolve() {
    for name in EXECUTION_ONLY {
        assert!(
            dendro_ir::ops::lookup_op(name).is_some(),
            "{name} is still emitted by the legacy registry"
        );
    }
}
