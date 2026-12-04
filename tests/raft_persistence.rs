//! H41: Raft snapshot persistence, timers and 2PC decisions in the log.

use dendro_ir::raft::{
    log_2pc_decision, replay_2pc_decisions, MemoryRaftLog, RaftCluster, RaftNode,
};
use dendro_ir::txn_protocol::{Decision, TwoPhaseCommit};

#[test]
fn a_snapshot_restores_term_votes_and_log() {
    let mut node = RaftNode::new(1, [1, 2, 3]);
    node.start_election();
    node.set_leader();
    node.propose("a").expect("propose");
    node.advance_commit(1);
    let snapshot = node.snapshot();

    let mut restored = RaftNode::new(1, [1, 2, 3]);
    restored.restore(&snapshot);
    assert_eq!(restored.term, node.term);
    assert_eq!(restored.voted_for, node.voted_for);
    assert_eq!(restored.last_index(), 1);
    assert_eq!(restored.commit_index, 1);

    let mut store = MemoryRaftLog::new();
    restored.persist(&mut store);
    let mut loaded = RaftNode::new(1, [1, 2, 3]);
    loaded.load(&store);
    assert_eq!(loaded.log, node.log);
}

#[test]
fn timers_only_fire_after_the_deadline() {
    let mut node = RaftNode::new(1, [1, 2, 3]);
    assert!(node.tick(50, 100).is_none());
    let vote = node.tick(100, 100).expect("election");
    assert_eq!(vote.term, 1);
    assert_eq!(node.role, dendro_ir::raft::Role::Candidate);

    node.set_leader();
    assert!(node.tick(1_000, 100).is_none(), "leaders do not campaign");
}

#[test]
fn a_2pc_decision_survives_replication_and_replay() {
    let mut cluster = RaftCluster::new([1, 2, 3]);
    assert!(cluster.elect(1));
    let committed = log_2pc_decision(&mut cluster, 1, 42, Decision::Commit).expect("log");
    assert_eq!(committed, 1);

    let decisions = replay_2pc_decisions(&cluster.nodes[&1].log);
    assert_eq!(decisions.get(&42), Some(&Decision::Commit));
    assert_eq!(replay_2pc_decisions(&cluster.nodes[&2].log).get(&42), Some(&Decision::Commit));

    // Restart from the follower's log and recover the prepared transaction.
    let snapshot = cluster.nodes[&2].snapshot();
    let mut restarted = RaftNode::new(2, [1, 2, 3]);
    restarted.restore(&snapshot);
    let decisions = replay_2pc_decisions(&restarted.log);
    let mut txn = TwoPhaseCommit::new(["a", "b"]);
    txn.prepare();
    let decision = *decisions.get(&42).expect("decision");
    assert_eq!(txn.recover(decision), 2);
}

#[test]
fn abort_decisions_are_also_logged() {
    let mut cluster = RaftCluster::new([1, 2, 3]);
    cluster.elect(1);
    log_2pc_decision(&mut cluster, 1, 7, Decision::Abort).expect("log");
    assert_eq!(
        replay_2pc_decisions(&cluster.nodes[&3].log).get(&7),
        Some(&Decision::Abort)
    );
}
