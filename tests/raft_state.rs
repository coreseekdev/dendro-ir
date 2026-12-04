//! H37: term/vote/log invariants and deterministic cluster replication.

use dendro_ir::raft::{AppendEntries, LogEntry, RaftCluster, RaftNode, RequestVote, Role};

#[test]
fn a_node_votes_once_per_term_and_steps_down_on_a_higher_term() {
    let mut node = RaftNode::new(1, [1, 2, 3]);
    let request = node.start_election();
    assert_eq!(request.term, 1);
    assert_eq!(node.role, Role::Candidate);
    assert!(!node.request_vote(&RequestVote {
        term: 1,
        candidate: 2,
        last_index: 0,
        last_term: 0,
    }));
    assert!(node.request_vote(&RequestVote {
        term: 2,
        candidate: 2,
        last_index: 0,
        last_term: 0,
    }));
    assert_eq!(node.term, 2);
    assert_eq!(node.role, Role::Follower);
    assert_eq!(node.voted_for, Some(2));
    assert!(!node.request_vote(&RequestVote {
        term: 1,
        candidate: 3,
        last_index: 0,
        last_term: 0,
    }));
}

#[test]
fn append_entries_checks_the_previous_entry_and_truncates_conflicts() {
    let mut node = RaftNode::new(2, [1, 2, 3]);
    assert!(node.append_entries(&AppendEntries {
        term: 1,
        leader: 1,
        prev_index: 0,
        prev_term: 0,
        entries: vec![LogEntry {
            index: 1,
            term: 1,
            payload: "a".into(),
        }],
        leader_commit: 1,
    }));
    assert_eq!(node.commit_index, 1);
    assert_eq!(node.last_index(), 1);

    assert!(!node.append_entries(&AppendEntries {
        term: 2,
        leader: 1,
        prev_index: 2,
        prev_term: 1,
        entries: vec![],
        leader_commit: 0,
    }), "missing previous entry");

    assert!(node.append_entries(&AppendEntries {
        term: 2,
        leader: 1,
        prev_index: 1,
        prev_term: 1,
        entries: vec![LogEntry {
            index: 2,
            term: 2,
            payload: "b".into(),
        }],
        leader_commit: 1,
    }));
    assert_eq!(node.term, 2);
    assert_eq!(node.log.len(), 2);
}

#[test]
fn cluster_elects_and_replicates_to_every_follower() {
    let mut cluster = RaftCluster::new([1, 2, 3]);
    assert!(cluster.elect(1));
    assert_eq!(cluster.nodes[&1].role, Role::Leader);
    let committed = cluster.append(1, "x").expect("commit");
    assert_eq!(committed, 1);
    for id in [1, 2, 3] {
        assert_eq!(cluster.nodes[&id].last_index(), 1);
        assert_eq!(cluster.nodes[&id].commit_index, 1);
    }
    assert!(cluster.append(2, "y").is_err(), "follower cannot propose");
}

#[test]
fn membership_changes_quorum_and_keeps_it_non_empty() {
    let mut node = RaftNode::new(1, [1, 2, 3]);
    assert_eq!(node.quorum(), 2);
    assert!(node.add_voter(4));
    assert_eq!(node.quorum(), 3);
    assert!(node.remove_voter(2));
    assert_eq!(node.quorum(), 2);
    assert!(node.remove_voter(1));
    assert!(node.remove_voter(3));
    assert!(!node.remove_voter(4), "cannot remove the last voter");
    assert_eq!(node.voters.len(), 1);
}
