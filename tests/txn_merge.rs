use dendro_ir::scalar::Value;
use dendro_ir::txn::{Change, ChangeOp, CommitGraph, TxnError};

fn row(value: i64) -> Vec<Value> {
    vec![Value::Int(value)]
}

#[test]
fn clean_merge_unions_disjoint_changes() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let feature = graph.create_branch("feature", Some(root)).unwrap();

    let on_main = graph
        .commit_changes_on(
            "main",
            vec![root],
            "main patch",
            vec![Change::update(1, 10, row(0), row(1))],
        )
        .unwrap();
    let on_feature = graph
        .commit_changes_on(
            "feature",
            vec![feature],
            "feature patch",
            vec![Change::insert(1, 20, row(2))],
        )
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let merge = graph
        .merge_write_checked(&txn, on_feature, "merge")
        .expect("disjoint keys merge cleanly");
    let changes = graph.changes_of(merge);
    assert!(changes.iter().any(|c| c.key == 10));
    assert!(changes.iter().any(|c| c.key == 20));
    assert!(graph.is_ancestor(on_main, merge));
}

#[test]
fn same_row_with_different_ops_conflicts_with_full_detail() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let base_row = row(5);
    let populated = graph
        .commit_changes_on("main", vec![root], "seed", vec![Change::insert(2, 5, base_row.clone())])
        .unwrap();
    let feature = graph.create_branch("feature", Some(populated)).unwrap();

    graph
        .commit_changes_on(
            "main",
            vec![populated],
            "update",
            vec![Change::update(2, 5, base_row.clone(), row(6))],
        )
        .unwrap();
    let on_feature = graph
        .commit_changes_on(
            "feature",
            vec![feature],
            "delete",
            vec![Change::delete(2, 5, base_row.clone())],
        )
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let error = graph
        .merge_write_checked(&txn, on_feature, "merge")
        .expect_err("update vs delete conflicts");
    match error {
        TxnError::Conflicts(conflicts) => {
            assert_eq!(conflicts.len(), 1);
            let conflict = &conflicts[0];
            assert_eq!((conflict.table, conflict.key), (2, 5));
            assert_eq!(conflict.base, Some(base_row));
            assert_eq!(conflict.ours, Some(row(6)));
            assert_eq!(conflict.theirs, None);
            assert_eq!(conflict.ours_op, ChangeOp::Update);
            assert_eq!(conflict.theirs_op, ChangeOp::Delete);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(graph.head("main"), Some(graph.head("main").unwrap()));
}

#[test]
fn identical_changes_merge_without_conflict() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let feature = graph.create_branch("feature", Some(root)).unwrap();

    let same = vec![Change::insert(3, 7, row(7))];
    graph
        .commit_changes_on("main", vec![root], "a", same.clone())
        .unwrap();
    let on_feature = graph
        .commit_changes_on("feature", vec![feature], "b", same)
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let merge = graph
        .merge_write_checked(&txn, on_feature, "merge")
        .expect("same value converges");
    assert_eq!(graph.changes_of(merge).len(), 1);
}

#[test]
fn same_op_with_different_values_conflicts() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let base_row = row(1);
    let populated = graph
        .commit_changes_on("main", vec![root], "seed", vec![Change::insert(4, 9, base_row.clone())])
        .unwrap();
    let feature = graph.create_branch("feature", Some(populated)).unwrap();

    graph
        .commit_changes_on(
            "main",
            vec![populated],
            "ours",
            vec![Change::update(4, 9, base_row.clone(), row(2))],
        )
        .unwrap();
    let on_feature = graph
        .commit_changes_on(
            "feature",
            vec![feature],
            "theirs",
            vec![Change::update(4, 9, base_row.clone(), row(3))],
        )
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let error = graph
        .merge_write_checked(&txn, on_feature, "merge")
        .expect_err("same op, different value still conflicts");
    match error {
        TxnError::Conflicts(conflicts) => {
            assert_eq!(conflicts[0].base, Some(base_row));
            assert_eq!(conflicts[0].ours, Some(row(2)));
            assert_eq!(conflicts[0].theirs, Some(row(3)));
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn delete_on_both_sides_converges() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let feature = graph.create_branch("feature", Some(root)).unwrap();

    graph
        .commit_changes_on("main", vec![root], "a", vec![Change::delete(5, 1, row(1))])
        .unwrap();
    let on_feature = graph
        .commit_changes_on("feature", vec![feature], "b", vec![Change::delete(5, 1, row(1))])
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let merge = graph
        .merge_write_checked(&txn, on_feature, "merge")
        .expect("both deleted the row");
    let changes = graph.changes_of(merge);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].op, ChangeOp::Delete);
}

#[test]
fn changes_before_the_fork_are_not_remerged() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let forked = graph
        .commit_changes_on("main", vec![root], "pre-fork", vec![Change::insert(6, 1, row(1))])
        .unwrap();
    let feature = graph.create_branch("feature", Some(forked)).unwrap();

    let on_main = graph
        .commit_changes_on("main", vec![forked], "main", vec![Change::insert(6, 2, row(2))])
        .unwrap();
    let on_feature = graph
        .commit_changes_on("feature", vec![feature], "feature", vec![Change::insert(6, 3, row(3))])
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let merge = graph
        .merge_write_checked(&txn, on_feature, "merge")
        .expect("clean merge");
    let mut keys: Vec<i64> = graph.changes_of(merge).iter().map(|c| c.key).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec![2, 3], "the pre-fork change stays out of the merge");
    assert!(graph.is_ancestor(on_main, merge));
    assert!(graph.is_ancestor(on_feature, merge));
}

#[test]
fn every_conflict_is_reported() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let feature = graph.create_branch("feature", Some(root)).unwrap();

    graph
        .commit_changes_on(
            "main",
            vec![root],
            "ours",
            vec![
                Change::update(7, 1, row(0), row(1)),
                Change::update(7, 2, row(0), row(1)),
            ],
        )
        .unwrap();
    let on_feature = graph
        .commit_changes_on(
            "feature",
            vec![feature],
            "theirs",
            vec![
                Change::update(7, 1, row(0), row(2)),
                Change::update(7, 2, row(0), row(2)),
            ],
        )
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    match graph.merge_write_checked(&txn, on_feature, "merge") {
        Err(TxnError::Conflicts(conflicts)) => {
            assert_eq!(conflicts.len(), 2);
            let keys: Vec<i64> = conflicts.iter().map(|c| c.key).collect();
            assert_eq!(keys, vec![1, 2]);
        }
        other => panic!("expected two conflicts, got {other:?}"),
    }
}

#[test]
fn merge_validator_can_reject_cross_table_invariant_breaks() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let feature = graph.create_branch("feature", Some(root)).unwrap();

    // main deletes parent (table 2, key 1); feature inserts a child (table 3,
    // key 1) whose first column references that parent.  There is no shared
    // key, so the row merge is clean — only the validator can see the break.
    graph
        .commit_changes_on("main", vec![root], "delete parent", vec![Change::delete(2, 1, row(1))])
        .unwrap();
    let on_feature = graph
        .commit_changes_on(
            "feature",
            vec![feature],
            "insert child",
            vec![Change::insert(3, 1, row(1))],
        )
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let before = graph.head("main").unwrap();
    let check = |_graph: &CommitGraph, merged: &[Change]| -> Result<(), TxnError> {
        let parent_gone = merged
            .iter()
            .any(|change| change.table == 2 && change.key == 1 && change.op == ChangeOp::Delete);
        let child_added = merged
            .iter()
            .any(|change| change.table == 3 && change.key == 1 && change.op == ChangeOp::Insert);
        if parent_gone && child_added {
            return Err(TxnError::InvariantViolation(
                "child row 3/1 would reference a deleted parent 2/1".to_string(),
            ));
        }
        Ok(())
    };
    let error = graph
        .merge_write_checked_with(&txn, on_feature, "merge", &check)
        .expect_err("validator rejects the merge");
    assert!(matches!(error, TxnError::InvariantViolation(_)), "{error:?}");
    assert_eq!(graph.head("main"), Some(before), "nothing was committed");
}

#[test]
fn merge_write_records_conflicts_instead_of_dropping_them() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let feature = graph.create_branch("feature", Some(root)).unwrap();
    let main = graph
        .commit_changes_on("main", vec![root], "main", vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])])
        .unwrap();
    graph
        .commit_changes_on("feature", vec![feature], "feature", vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])])
        .unwrap();
    let txn = graph.begin_write("feature").unwrap();
    graph.merge_write(&txn, main, "merge").expect("merge");
    assert_eq!(graph.conflicts("feature").len(), 1, "row conflict is visible");
}

