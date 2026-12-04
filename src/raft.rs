//! Raft reference state machine (H37).
//!
//! Pure term/log transitions plus a deterministic in-process cluster harness.
//! Networking, durable log and timers remain host-owned.

use std::collections::{BTreeMap, BTreeSet};

use crate::txn_protocol::Decision;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Follower,
    Candidate,
    Leader,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub index: u64,
    pub term: u64,
    pub payload: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestVote {
    pub term: u64,
    pub candidate: u32,
    pub last_index: u64,
    pub last_term: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallSnapshot {
    pub term: u64,
    pub leader: u32,
    pub last_index: u64,
    pub last_term: u64,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppendEntries {
    pub term: u64,
    pub leader: u32,
    pub prev_index: u64,
    pub prev_term: u64,
    pub entries: Vec<LogEntry>,
    pub leader_commit: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryRaftLog {
    entries: Vec<LogEntry>,
}

impl MemoryRaftLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[LogEntry] {
        &self.entries
    }

    pub fn append(&mut self, entry: LogEntry) {
        self.entries.push(entry);
    }

    pub fn truncate(&mut self, len: usize) {
        self.entries.truncate(len);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RaftSnapshot {
    pub term: u64,
    pub voted_for: Option<u32>,
    pub commit_index: u64,
    pub last_applied: u64,
    pub entries: Vec<LogEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RaftNode {
    pub id: u32,
    pub term: u64,
    pub voted_for: Option<u32>,
    pub role: Role,
    pub log: Vec<LogEntry>,
    pub commit_index: u64,
    pub last_applied: u64,
    pub leader: Option<u32>,
    pub voters: BTreeSet<u32>,
}

impl RaftNode {
    pub fn new(id: u32, voters: impl IntoIterator<Item = u32>) -> Self {
        Self {
            id,
            term: 0,
            voted_for: None,
            role: Role::Follower,
            log: Vec::new(),
            commit_index: 0,
            last_applied: 0,
            leader: None,
            voters: voters.into_iter().collect(),
        }
    }

    pub fn quorum(&self) -> usize {
        self.voters.len() / 2 + 1
    }

    pub fn last_index(&self) -> u64 {
        self.log.last().map_or(0, |entry| entry.index)
    }

    pub fn last_term(&self) -> u64 {
        self.log.last().map_or(0, |entry| entry.term)
    }

    pub fn start_election(&mut self) -> RequestVote {
        self.term += 1;
        self.role = Role::Candidate;
        self.voted_for = Some(self.id);
        self.leader = None;
        RequestVote {
            term: self.term,
            candidate: self.id,
            last_index: self.last_index(),
            last_term: self.last_term(),
        }
    }

    pub fn request_vote(&mut self, request: &RequestVote) -> bool {
        if request.term < self.term {
            return false;
        }
        if request.term > self.term {
            self.term = request.term;
            self.voted_for = None;
            self.role = Role::Follower;
        }
        let up_to_date = request.last_term > self.last_term()
            || (request.last_term == self.last_term() && request.last_index >= self.last_index());
        if !up_to_date {
            return false;
        }
        match self.voted_for {
            None => {
                self.voted_for = Some(request.candidate);
                true
            }
            Some(candidate) => candidate == request.candidate,
        }
    }

    pub fn append_entries(&mut self, request: &AppendEntries) -> bool {
        if request.term < self.term {
            return false;
        }
        self.term = request.term;
        self.role = Role::Follower;
        self.leader = Some(request.leader);
        if request.prev_index > 0 {
            match self.log.get((request.prev_index - 1) as usize) {
                Some(entry) if entry.term == request.prev_term => {}
                _ => return false,
            }
        }
        for entry in &request.entries {
            let position = (entry.index - 1) as usize;
            match self.log.get(position) {
                Some(existing) if existing.term != entry.term => {
                    self.log.truncate(position);
                    self.log.push(entry.clone());
                }
                Some(_) => {}
                None => self.log.push(entry.clone()),
            }
        }
        if request.leader_commit > self.commit_index {
            self.commit_index = request.leader_commit.min(self.last_index());
        }
        true
    }

    /// Install a leader snapshot: the log is replaced and the commit point
    /// moves to the snapshot index.
    pub fn install_snapshot(&mut self, request: &InstallSnapshot) -> bool {
        if request.term < self.term {
            return false;
        }
        self.term = request.term;
        self.role = Role::Follower;
        self.leader = Some(request.leader);
        self.log.clear();
        self.commit_index = self.commit_index.max(request.last_index);
        self.last_applied = self.last_applied.max(request.last_index);
        true
    }

    pub fn set_leader(&mut self) {
        if self.role == Role::Candidate {
            self.role = Role::Leader;
            self.leader = Some(self.id);
        }
    }

    pub fn propose(&mut self, payload: impl Into<String>) -> Result<u64, String> {
        if self.role != Role::Leader {
            return Err("raft: not the leader".to_string());
        }
        let index = self.last_index() + 1;
        self.log.push(LogEntry {
            index,
            term: self.term,
            payload: payload.into(),
        });
        Ok(index)
    }

    pub fn advance_commit(&mut self, matched_index: u64) {
        self.commit_index = self.commit_index.max(matched_index.min(self.last_index()));
    }

    /// Snapshot the durable portion: term/vote, commit pointers and log.
    pub fn snapshot(&self) -> RaftSnapshot {
        RaftSnapshot {
            term: self.term,
            voted_for: self.voted_for,
            commit_index: self.commit_index,
            last_applied: self.last_applied,
            entries: self.log.clone(),
        }
    }

    pub fn restore(&mut self, snapshot: &RaftSnapshot) {
        self.term = snapshot.term;
        self.voted_for = snapshot.voted_for;
        self.commit_index = snapshot.commit_index;
        self.last_applied = snapshot.last_applied;
        self.log = snapshot.entries.clone();
        self.role = Role::Follower;
        self.leader = None;
    }

    pub fn persist(&self, store: &mut MemoryRaftLog) {
        store.entries = self.log.clone();
    }

    pub fn load(&mut self, store: &MemoryRaftLog) {
        self.log = store.entries.clone();
    }

    /// Return a vote request when the election deadline has passed.
    pub fn tick(&mut self, now_ms: u64, deadline_ms: u64) -> Option<RequestVote> {
        if now_ms >= deadline_ms && self.role != Role::Leader {
            Some(self.start_election())
        } else {
            None
        }
    }

    pub fn add_voter(&mut self, id: u32) -> bool {
        self.voters.insert(id)
    }

    pub fn remove_voter(&mut self, id: u32) -> bool {
        if self.voters.len() <= 1 {
            return false;
        }
        self.voters.remove(&id)
    }
}

/// Log a 2PC decision through Raft; the payload is replayed on recovery.
pub fn log_2pc_decision(
    cluster: &mut RaftCluster,
    leader: u32,
    txn_id: u64,
    decision: Decision,
) -> Result<u64, String> {
    let name = match decision {
        Decision::Commit => "commit",
        Decision::Abort => "abort",
    };
    cluster.append(leader, format!("2pc:{txn_id}:{name}"))
}

/// Replay committed log entries into the 2PC decision table.
pub fn replay_2pc_decisions(entries: &[LogEntry]) -> BTreeMap<u64, Decision> {
    let mut decisions = BTreeMap::new();
    for entry in entries {
        let parts: Vec<&str> = entry.payload.split(':').collect();
        if parts.len() == 3 && parts[0] == "2pc" {
            if let Ok(txn_id) = parts[1].parse::<u64>() {
                let decision = match parts[2] {
                    "commit" => Some(Decision::Commit),
                    "abort" => Some(Decision::Abort),
                    _ => None,
                };
                if let Some(decision) = decision {
                    decisions.insert(txn_id, decision);
                }
            }
        }
    }
    decisions
}

/// Deterministic in-process cluster used by the simulation tests.
#[derive(Clone, Debug, Default)]
pub struct RaftCluster {
    pub nodes: BTreeMap<u32, RaftNode>,
}

impl RaftCluster {
    pub fn new(ids: impl IntoIterator<Item = u32>) -> Self {
        let ids: Vec<u32> = ids.into_iter().collect();
        let nodes = ids
            .iter()
            .map(|id| (*id, RaftNode::new(*id, ids.iter().copied())))
            .collect();
        Self { nodes }
    }

    pub fn elect(&mut self, id: u32) -> bool {
        self.elect_reachable(id, |_| true)
    }

    /// Elect while only `reachable` peers can receive the vote request.
    pub fn elect_reachable(&mut self, id: u32, reachable: impl Fn(u32) -> bool) -> bool {
        let Some(node) = self.nodes.get_mut(&id) else {
            return false;
        };
        let request = node.start_election();
        let quorum = node.quorum();
        let mut votes = 1;
        for other in self.nodes.values_mut() {
            if other.id != id && reachable(other.id) && other.request_vote(&request) {
                votes += 1;
            }
        }
        if votes >= quorum {
            self.nodes.get_mut(&id).expect("node").set_leader();
            true
        } else {
            false
        }
    }

    /// Leader appends and replicates; commits at quorum.
    pub fn append(&mut self, leader: u32, payload: impl Into<String>) -> Result<u64, String> {
        let index = self
            .nodes
            .get_mut(&leader)
            .ok_or_else(|| "raft: unknown leader".to_string())?
            .propose(payload)?;
        let term = self.nodes[&leader].term;
        let mut acks = 1usize;
        let peers: Vec<u32> = self.nodes.keys().copied().filter(|id| *id != leader).collect();
        for peer in &peers {
            let leader_node = self.nodes.get(&leader).expect("leader");
            let prev_index = self.nodes[peer].last_index();
            let prev_term = self.nodes[peer].last_term();
            let entries = leader_node
                .log
                .iter()
                .filter(|entry| entry.index > prev_index)
                .cloned()
                .collect();
            let accepted = self.nodes.get_mut(peer).expect("peer").append_entries(&AppendEntries {
                term,
                leader,
                prev_index,
                prev_term,
                entries,
                leader_commit: 0,
            });
            if accepted {
                acks += 1;
            }
        }
        let quorum = self.nodes[&leader].quorum();
        if acks >= quorum {
            self.nodes.get_mut(&leader).expect("leader").advance_commit(index);
            let commit = self.nodes[&leader].commit_index;
            for peer in peers {
                let node = self.nodes.get_mut(&peer).expect("peer");
                node.advance_commit(commit);
            }
            Ok(commit)
        } else {
            Err(format!("raft: quorum not reached ({acks}/{quorum})"))
        }
    }
}
