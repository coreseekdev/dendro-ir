//! H27: incremental key-group checkpoints, spill and rescale ownership.

use dendro_ir::stream_exec::StateBackend;
use dendro_ir::stream_state::{GroupedStateBackend, RescalePlan};
use dendro_ir::streaming::StateKey;

fn key(name: &str) -> StateKey {
    StateKey::new(0, name.as_bytes().to_vec())
}

#[test]
fn checkpoint_covers_only_the_requested_key_groups() {
    let mut backend = GroupedStateBackend::new(1024);
    backend.put(0, key("a"), 1);
    backend.put(1, key("b"), 2);
    let snapshot = backend.checkpoint(&[1]);
    assert_eq!(snapshot.groups.len(), 1);
    assert!(snapshot.groups.contains_key(&1));

    let mut restored = GroupedStateBackend::new(1024);
    restored.restore(&snapshot);
    assert_eq!(restored.get(1, &key("b")), Some(2));
    assert_eq!(restored.get(0, &key("a")), None, "group 0 was not in the snapshot");
}

#[test]
fn budget_spills_state_but_keeps_it_readable() {
    let mut backend = GroupedStateBackend::new(16);
    backend.put(0, key("k0"), 10);
    backend.put(0, key("k1"), 20);
    backend.put(0, key("k2"), 30);
    assert_eq!(backend.len(), 3);
    assert!(backend.spilled() >= 1, "old entries moved to spill");
    assert_eq!(backend.get(0, &key("k0")), Some(10));
    assert_eq!(backend.get(0, &key("k2")), Some(30));

    let snapshot = backend.checkpoint(&[0]);
    let mut restored = GroupedStateBackend::new(16);
    restored.restore(&snapshot);
    assert_eq!(restored.get(0, &key("k0")), Some(10));
    assert_eq!(restored.get(0, &key("k2")), Some(30));
}

#[test]
fn rescale_moves_ownership_without_moving_keys() {
    let plan = RescalePlan::new(2, 4).expect("valid plan");
    let (before, after) = plan.assignments(8);
    assert_eq!(before.get(&3), Some(&1));
    assert_eq!(after.get(&3), Some(&3));
    assert_eq!(plan.owner(2, 2), 0);
    assert_eq!(plan.owner(2, 4), 2);

    let mut backend = GroupedStateBackend::new(1024).with_backend(StateBackend::RocksDb);
    assert_eq!(backend.backend(), StateBackend::RocksDb);
    backend.put(3, key("a"), 7);
    assert_eq!(backend.get(3, &key("a")), Some(7), "key groups are stable");

    assert!(RescalePlan::new(2, 0).is_err());
}
