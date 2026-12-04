//! H48: deterministic links, partitioned elections and snapshot install.

use dendro_ir::net_sim::{order, Delivery, Link, NetworkSim};
use dendro_ir::raft::{InstallSnapshot, RaftCluster, RaftNode, Role};

#[test]
fn links_delay_drop_and_partition_deterministically() {
    let mut net = NetworkSim::new(7);
    net.link(1, 2, Link { delay_ms: 10, drop_rate: 0.0, partitioned: false });
    let delivery = net.send(1, 2, b"x".to_vec(), 100).expect("delivered");
    assert_eq!(delivery.at_ms, 110);

    net.link(1, 3, Link { delay_ms: 0, drop_rate: 1.0, partitioned: false });
    assert!(net.send(1, 3, b"y".to_vec(), 100).is_none());

    net.partition(1, 4);
    assert!(net.send(1, 4, b"z".to_vec(), 100).is_none());
    assert!(net.send(4, 1, b"z".to_vec(), 100).is_none());

    let ordered = order(vec![
        Delivery { at_ms: 30, payload: b"b".to_vec() },
        Delivery { at_ms: 10, payload: b"a".to_vec() },
    ]);
    assert_eq!(ordered[0].at_ms, 10);
}

#[test]
fn a_partitioned_candidate_cannot_reach_quorum() {
    let mut cluster = RaftCluster::new([1, 2, 3, 4, 5]);
    assert!(!cluster.elect_reachable(1, |id| id == 1 || id == 2));
    assert_eq!(cluster.nodes[&1].role, Role::Candidate);
    assert!(cluster.elect_reachable(1, |id| id <= 3));
    assert_eq!(cluster.nodes[&1].role, Role::Leader);
}

#[test]
fn snapshot_install_moves_the_commit_point_and_clears_the_log() {
    let mut node = RaftNode::new(2, [1, 2, 3]);
    node.append_entries(&dendro_ir::raft::AppendEntries {
        term: 1,
        leader: 1,
        prev_index: 0,
        prev_term: 0,
        entries: vec![dendro_ir::raft::LogEntry {
            index: 1,
            term: 1,
            payload: "a".into(),
        }],
        leader_commit: 1,
    });
    assert!(node.install_snapshot(&InstallSnapshot {
        term: 2,
        leader: 1,
        last_index: 10,
        last_term: 2,
        data: b"snapshot".to_vec(),
    }));
    assert_eq!(node.term, 2);
    assert_eq!(node.commit_index, 10);
    assert!(node.log.is_empty());
    assert!(!node.install_snapshot(&InstallSnapshot {
        term: 1,
        leader: 3,
        last_index: 11,
        last_term: 1,
        data: vec![],
    }));
}
