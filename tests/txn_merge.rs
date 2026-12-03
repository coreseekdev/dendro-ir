use dendro_ir::txn::{Change, ChangeOp, CommitGraph, TxnError};

fn change(table: u32, key: i64, op: ChangeOp) -> Change {
    Change { table, key, op }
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
            vec![change(1, 10, ChangeOp::Update)],
        )
        .unwrap();
    let on_feature = graph
        .commit_changes_on(
            "feature",
            vec![feature],
            "feature patch",
            vec![change(1, 20, ChangeOp::Insert)],
        )
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let merged = graph
        .merge_write_checked(&txn, on_feature, "merge");
    let merge = merged.expect("disjoint keys merge cleanly");
    let changes = graph.changes_of(merge);
    assert!(changes.iter().any(|c| c.key == 10));
    assert!(changes.iter().any(|c| c.key == 20));
    assert!(graph.is_ancestor(on_main, merge));
}

#[test]
fn same_row_with_different_ops_conflicts() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let feature = graph.create_branch("feature", Some(root)).unwrap();

    graph
        .commit_changes_on("main", vec![root], "delete", vec![change(2, 5, ChangeOp::Delete)])
        .unwrap();
    let on_feature = graph
        .commit_changes_on(
            "feature",
            vec![feature],
            "update",
            vec![change(2, 5, ChangeOp::Update)],
        )
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let error = graph
        .merge_write_checked(&txn, on_feature, "merge");
    assert!(
        matches!(error, Err(TxnError::Conflict { table: 2, key: 5 })),
        "{error:?}"
    );
}

#[test]
fn identical_changes_merge_without_conflict() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let feature = graph.create_branch("feature", Some(root)).unwrap();

    let same = vec![change(3, 7, ChangeOp::Insert)];
    graph
        .commit_changes_on("main", vec![root], "a", same.clone())
        .unwrap();
    let on_feature = graph
        .commit_changes_on("feature", vec![feature], "b", same)
        .unwrap();

    let txn = graph.begin_write("main").unwrap();
    let merge = graph
        .merge_write_checked(&txn, on_feature, "merge")
        .expect("same op on same key is not a conflict");
    assert_eq!(graph.changes_of(merge).len(), 1);
}
