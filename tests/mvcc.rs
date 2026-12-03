//! H15: snapshot visibility, isolation-level conflict rules, and GC horizon.

use dendro_ir::mvcc::{
    collect_garbage, CommitError, ConflictScope, GcSafePoint, IsolationLevel, MvccTxn, Predicate,
    Snapshot,
};
use dendro_ir::scalar::Value;
use dendro_ir::storage::MemoryStorage;

fn fixture() -> MemoryStorage {
    let mut store = MemoryStorage::new(0);
    store.insert(1, 1, 5, vec![Value::Int(10)]);
    store
}

fn txn(level: IsolationLevel, at: i64) -> MvccTxn {
    MvccTxn::new(1, level, Snapshot::new("main", at))
}

#[test]
fn reads_are_pinned_to_the_transaction_snapshot() {
    let store = fixture();
    let mut reader = txn(IsolationLevel::ReadCommitted, 5);
    assert_eq!(reader.read(&store, 1, 1), Some(vec![Value::Int(10)]));

    let mut writer = store.clone();
    writer.insert(1, 1, 6, vec![Value::Int(20)]);
    assert_eq!(reader.read(&writer, 1, 1), Some(vec![Value::Int(10)]));
    assert_eq!(writer.row_at(1, 1, 5), Some(vec![Value::Int(10)]));
    assert_eq!(writer.row_at(1, 1, 6), Some(vec![Value::Int(20)]));
}

#[test]
fn write_write_conflicts_are_detected_at_every_level() {
    for level in [
        IsolationLevel::ReadCommitted,
        IsolationLevel::RepeatableRead,
        IsolationLevel::Snapshot,
        IsolationLevel::Serializable,
    ] {
        let mut store = fixture();
        let mut writer = txn(level, 5);
        writer.write(1, 1, vec![Value::Int(11)]);
        // Another writer lands first.
        store.insert(1, 1, 6, vec![Value::Int(12)]);
        let error = writer.commit(&mut store, 7).expect_err("write/write");
        match error {
            CommitError::Conflict(conflict) => {
                assert_eq!(conflict.scope, ConflictScope::Row);
                assert_eq!(conflict.key, Some(1));
            }
            CommitError::NotActive => panic!("unexpected state"),
        }
    }
}

#[test]
fn read_write_conflicts_require_repeatable_read_or_stronger() {
    let mut store = fixture();

    let mut committed = txn(IsolationLevel::ReadCommitted, 5);
    assert_eq!(committed.read(&store, 1, 1), Some(vec![Value::Int(10)]));
    store.insert(1, 1, 6, vec![Value::Int(20)]);
    assert!(committed.commit(&mut store, 7).is_ok(), "RC ignores read changes");

    let mut store = fixture();
    let mut repeatable = txn(IsolationLevel::RepeatableRead, 5);
    assert_eq!(repeatable.read(&store, 1, 1), Some(vec![Value::Int(10)]));
    store.insert(1, 1, 6, vec![Value::Int(30)]);
    let error = repeatable.commit(&mut store, 7).expect_err("RR read/write");
    matches!(error, CommitError::Conflict(conflict) if conflict.scope == ConflictScope::Row);
}

#[test]
fn predicate_conflicts_are_serializable_only() {
    let predicate = Predicate::new(1, 0, Some(0), Some(100));
    let mut store = fixture();

    let mut snapshot = txn(IsolationLevel::Snapshot, 5);
    assert_eq!(snapshot.read_range(&store, predicate).len(), 1);
    store.insert(1, 2, 6, vec![Value::Int(20)]);
    snapshot.write(2, 1, vec![Value::Int(1)]);
    assert!(snapshot.commit(&mut store, 7).is_ok(), "SI allows write skew");

    let mut store = fixture();
    let mut serializable = txn(IsolationLevel::Serializable, 5);
    assert_eq!(serializable.read_range(&store, predicate).len(), 1);
    store.insert(1, 2, 6, vec![Value::Int(40)]);
    serializable.write(2, 1, vec![Value::Int(1)]);
    let error = serializable.commit(&mut store, 7).expect_err("predicate");
    match error {
        CommitError::Conflict(conflict) => {
            assert_eq!(conflict.scope, ConflictScope::Predicate);
            assert_eq!(conflict.table, 1);
        }
        CommitError::NotActive => panic!("unexpected state"),
    }
}

#[test]
fn abort_discards_writes_and_blocks_later_commit() {
    let mut store = fixture();
    let mut txn = txn(IsolationLevel::Serializable, 5);
    txn.write(1, 2, vec![Value::Int(99)]);
    assert_eq!(txn.write_set(), vec![(1, 2)]);
    txn.abort();
    assert_eq!(txn.state(), "aborted");
    assert!(txn.write_set().is_empty());
    assert_eq!(txn.commit(&mut store, 6), Err(CommitError::NotActive));
    assert_eq!(store.row_at(1, 2, 6), None);
}

#[test]
fn commit_applies_writes_at_the_new_commit_timestamp() {
    let mut store = fixture();
    let mut txn = txn(IsolationLevel::Snapshot, 5);
    txn.write(1, 2, vec![Value::Int(20)]);
    txn.delete(1, 1);
    assert_eq!(txn.commit(&mut store, 8).expect("commit"), 2);
    assert_eq!(store.row_at(1, 2, 8), Some(vec![Value::Int(20)]));
    assert_eq!(store.row_at(1, 1, 7), Some(vec![Value::Int(10)]));
    assert_eq!(store.row_at(1, 1, 8), None);
    assert_eq!(txn.state(), "committed");
}

#[test]
fn a_committed_transaction_becomes_a_branch_patch() {
    use dendro_ir::mvcc::commit_to_graph;
    use dendro_ir::txn::{ChangeOp, CommitGraph};

    let mut storage = fixture();
    storage.insert(1, 2, 5, vec![Value::Int(2)]);
    storage.insert(1, 3, 5, vec![Value::Int(3)]);
    let mut graph = CommitGraph::new();
    let root = graph.create_branch("main", None).unwrap();

    let mut txn = txn(IsolationLevel::Snapshot, 5);
    txn.write(1, 1, vec![Value::Int(11)]);
    txn.write(1, 4, vec![Value::Int(44)]);
    txn.delete(1, 3);
    txn.commit(&mut storage, 6).expect("commit");

    let commit = commit_to_graph(
        &mut graph,
        "main",
        vec![root],
        "mvcc patch",
        &txn,
        &storage,
        6,
    )
    .expect("graph commit");
    assert_eq!(graph.head("main"), Some(commit));
    let changes = graph.changes_of(commit);
    assert_eq!(changes.len(), 3);
    assert!(changes.iter().any(|change| change.op == ChangeOp::Update && change.key == 1));
    assert!(changes.iter().any(|change| change.op == ChangeOp::Insert && change.key == 4));
    assert!(changes.iter().any(|change| change.op == ChangeOp::Delete && change.key == 3));
}

#[test]
fn gc_keeps_the_base_version_at_the_safe_point() {
    let mut store = MemoryStorage::new(0);
    store.insert(1, 1, 5, vec![Value::Int(1)]);
    store.insert(1, 1, 6, vec![Value::Int(2)]);
    store.delete(1, 1, 7);
    store.insert(1, 2, 6, vec![Value::Int(3)]);

    assert_eq!(collect_garbage(&mut store, GcSafePoint::new(6)), 1);
    assert_eq!(store.row_at(1, 1, 6), Some(vec![Value::Int(2)]));
    assert_eq!(store.row_at(1, 1, 7), None);
    assert_eq!(store.row_at(1, 2, 6), Some(vec![Value::Int(3)]));
    assert_eq!(store.row_at(1, 1, 5), None, "version below horizon is gone");
}
