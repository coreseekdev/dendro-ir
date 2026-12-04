//! H31: quorum commit, failover and read index.

use dendro_ir::replication::ReplicationGroup;

#[test]
fn entries_commit_only_with_a_quorum() {
    let mut group = ReplicationGroup::new(1, [1, 2, 3]);
    assert_eq!(group.quorum(), 2);
    assert_eq!(group.append("a").expect("commit"), 1);
    group.fail(3);
    assert_eq!(group.append("b").expect("commit with 2"), 2);
    group.fail(2);
    assert!(group.append("c").is_err(), "only the leader is left");
    assert_eq!(group.commit_index(), 2);

    // A healed follower catches up, including the uncommitted entry.
    group.heal(2);
    assert_eq!(group.append("d").expect("quorum back"), 4);
    assert_eq!(group.entries(2).len(), 4);
    assert_eq!(group.read_index(), Some(4));
}

#[test]
fn failover_preserves_committed_entries() {
    let mut group = ReplicationGroup::new(1, [1, 2, 3]);
    group.append("a").expect("commit");
    group.append("b").expect("commit");
    group.fail(1);
    let leader = group.promote().expect("new leader");
    assert_ne!(leader, 1);
    assert_eq!(group.commit_index(), 2);
    assert_eq!(group.append("c").expect("new leader commits"), 3);
    assert_eq!(group.read_index(), Some(3));
}

#[test]
fn reads_stop_without_a_quorum() {
    let mut group = ReplicationGroup::new(1, [1, 2, 3]);
    group.append("a").expect("commit");
    group.fail(2);
    group.fail(3);
    assert_eq!(group.read_index(), None);
    group.heal(2);
    assert_eq!(group.read_index(), Some(1));
}
