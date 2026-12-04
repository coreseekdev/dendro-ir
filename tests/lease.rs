//! H22: long queries pin a snapshot and block GC from moving past it.

use dendro_ir::lease::{gc_with_leases, SnapshotRegistry};
use dendro_ir::scalar::Value;
use dendro_ir::storage::MemoryStorage;

fn store() -> MemoryStorage {
    let mut store = MemoryStorage::new(0);
    for commit in 1..=5 {
        store.insert(1, 1, commit, vec![Value::Int(commit * 10)]);
    }
    store
}

#[test]
fn an_active_lease_holds_the_gc_safe_point() {
    let mut store = store();
    let mut registry = SnapshotRegistry::new();
    let lease = registry.acquire(2, 1_000, 100);
    assert_eq!(registry.active_min(100), Some(2));
    assert_eq!(registry.safe_point(100, 5), 2);

    gc_with_leases(&mut store, &mut registry, 100, 5);
    assert_eq!(store.row_at(1, 1, 2), Some(vec![Value::Int(20)]));
    assert_eq!(store.row_at(1, 1, 5), Some(vec![Value::Int(50)]));

    assert!(registry.release(lease.id));
    gc_with_leases(&mut store, &mut registry, 100, 5);
    assert_eq!(store.row_at(1, 1, 2), None, "released snapshot can be collected");
    assert_eq!(store.row_at(1, 1, 5), Some(vec![Value::Int(50)]));
}

#[test]
fn expired_leases_no_longer_block_gc() {
    let mut store = store();
    let mut registry = SnapshotRegistry::new();
    registry.acquire(1, 10, 100);
    assert_eq!(registry.expire(109), 0);
    assert_eq!(registry.expire(111), 1);
    assert!(registry.is_empty());

    gc_with_leases(&mut store, &mut registry, 111, 5);
    assert_eq!(store.row_at(1, 1, 1), None);
}

#[test]
fn renew_extends_a_lease_but_not_after_expiry() {
    let mut registry = SnapshotRegistry::new();
    let lease = registry.acquire(3, 10, 100);
    assert!(registry.renew(lease.id, 10, 105));
    assert_eq!(registry.expire(114), 0);
    assert!(registry.renew(lease.id, 10, 114));
    assert_eq!(registry.expire(114), 0);
    assert_eq!(registry.expire(130), 1);
    assert!(!registry.renew(lease.id, 10, 130));
}
