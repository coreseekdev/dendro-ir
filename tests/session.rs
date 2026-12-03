use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, TxnContext};
use dendro_ir::session::Session;

fn plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(dendro_ir::exec_plan::SourceKind::Values));
    fragment.sources.push(source);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn first_call_misses_then_hits() {
    let mut session = Session::new("catalog-1", "main", 4);
    let plan = plan();
    assert!(session.cached(&plan).is_ok());
    let stats = session.cache().stats();
    assert_eq!(stats.misses, 1, "encode path is a miss");

    assert!(session.cached(&plan).is_ok());
    let stats = session.cache().stats();
    assert_eq!(stats.hits, 1);
    assert_eq!(session.cache().len(), 1);
}

#[test]
fn catalog_change_invalidates_the_key() {
    let plan = plan();
    let mut first = Session::new("catalog-1", "main", 4);
    first.cached(&plan).unwrap();

    let mut second = Session::new("catalog-2", "main", 4);
    second.cached(&plan).unwrap();
    assert!(second.cache().stats().misses >= 1);
    // A fresh session never sees the other session cache anyway, so check keys
    // directly: the same plan under two catalogs must not match.
    let left = first.plan_key(&plan).unwrap();
    let right = second.plan_key(&plan).unwrap();
    assert!(!left.matches(&right));
}

#[test]
fn snapshot_is_part_of_the_session_key() {
    let plan = plan();
    let mut pinned = Session::new("catalog-1", "main", 4).with_snapshot(0xabc);
    assert_eq!(pinned.plan_key(&plan).unwrap().snapshot, Some(0xabc));
    pinned.cached(&plan).unwrap();

    let mut other = Session::new("catalog-1", "main", 4).with_snapshot(0xdef);
    let left = pinned.plan_key(&plan).unwrap();
    let right = other.plan_key(&plan).unwrap();
    assert!(!left.matches(&right));
    assert!(other.cached(&plan).is_ok());
}

#[test]
fn session_follows_the_plan_transaction() {
    let mut plan = plan();
    plan.txn = Some(TxnContext::new("feature", 7));
    let mut session = Session::new("catalog-1", "feature", 2);
    let key = session.plan_key(&plan).unwrap();
    assert_eq!(key.snapshot, Some(7));
    assert!(session.cached(&plan).is_ok());
}

#[test]
fn invalidate_drops_every_plan() {
    let mut session = Session::new("catalog-1", "main", 4);
    session.cached(&plan()).unwrap();
    assert_eq!(session.cache().len(), 1);
    session.invalidate();
    assert!(session.cache().is_empty());
}
