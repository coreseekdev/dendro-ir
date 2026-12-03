use dendro_ir::txn::{CommitGraph, TxnError};

#[test]
fn branch_starts_at_a_root_commit() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    assert_eq!(graph.head("main"), Some(root));
    assert!(graph.commit(root).is_some());
    assert_eq!(graph.branch_names(), vec!["main"]);
}

#[test]
fn fast_forward_commit_advances_the_branch() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let next = graph.commit_on("main", vec![root], "insert batch").unwrap();
    assert_eq!(graph.head("main"), Some(next));
    assert!(graph.is_ancestor(root, next));
    assert!(!graph.is_ancestor(next, root));
}

#[test]
fn stale_write_is_rejected_as_non_fast_forward() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let txn = graph.begin_write("main").unwrap();

    // Another writer lands first.
    graph.commit_on("main", vec![root], "other writer").unwrap();

    let error = graph
        .commit_write(&txn, "mine")
        .expect_err("stale base must not fast-forward");
    assert!(matches!(error, TxnError::NonFastForward { .. }), "{error}");
}

#[test]
fn merge_commit_joins_two_branches() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let feature = graph.create_branch("feature", Some(root)).unwrap();
    assert_eq!(feature, root, "branch points at the same commit");

    let on_main = graph.commit_on("main", vec![root], "main work").unwrap();
    let on_feature = graph.commit_on("feature", vec![root], "feature work").unwrap();
    assert_eq!(graph.merge_base(on_main, on_feature), Some(root));

    let txn = graph.begin_write("main").unwrap();
    let merge = graph.merge_write(&txn, on_feature, "merge feature").unwrap();
    assert_eq!(graph.head("main"), Some(merge));
    assert!(graph.is_ancestor(on_main, merge));
    assert!(graph.is_ancestor(on_feature, merge));
}

#[test]
fn snapshot_read_still_sees_the_old_commit() {
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();
    let read = graph.begin_read("main").unwrap();
    graph.commit_on("main", vec![root], "later write").unwrap();
    assert_eq!(read.snapshot, root, "read transaction keeps its snapshot");
    assert_eq!(graph.head("main"), Some(graph.head("main").unwrap()));
}

#[test]
fn unknown_branch_and_duplicate_branch_are_errors() {
    let mut graph = CommitGraph::new();
    graph.create_branch("main", None).unwrap();
    assert!(matches!(
        graph.begin_read("missing"),
        Err(TxnError::UnknownBranch(_))
    ));
    assert!(matches!(
        graph.create_branch("main", None),
        Err(TxnError::BranchExists(_))
    ));
}

#[test]
fn plan_carries_its_branch_and_base_commit() {
    use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind, TxnContext};

    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan.txn = Some(TxnContext::new("feature", 0xabc));

    let key = plan.plan_key("catalog-1", "feature").unwrap();
    assert_eq!(key.snapshot, Some(0xabc));

    let program = plan.to_bitcode().unwrap();
    let bytes = dendro_ir::bitcode::encode(&program).unwrap();
    let decoded = dendro_ir::bitcode::decode(&bytes).unwrap();
    let restored = ExecutionPlan::from_bitcode(&decoded).unwrap();
    assert_eq!(restored.txn, plan.txn);
}

#[test]
fn different_base_commits_produce_different_keys() {
    use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, SinkKind, SourceKind, TxnContext};

    let build = |base: u64| {
        let mut fragment = Fragment::new(FragmentId(0));
        let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
        let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
        fragment.sources.push(source);
        fragment.sinks.push(sink);
        let mut plan = ExecutionPlan::new(FragmentId(0));
        plan.add_fragment(fragment);
        plan.txn = Some(TxnContext::new("main", base));
        plan.plan_key("catalog-1", "main").unwrap()
    };
    let first = build(1);
    let second = build(2);
    assert!(!first.matches(&second), "snapshot is part of the key");
}
