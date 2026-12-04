//! Raft reference state machine (H37).
//!
//! Pure term/log transitions plus a deterministic in-process cluster harness.
//! Networking, durable log and timers remain host-owned.

use std::collections::{BTreeMap, BTreeSet};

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
pub struct AppendEntries {
    pub term: u64,
    pub leader: u32,
    pub prev_index: u64,
    pub prev_term: u64,
    pub entries: Vec<LogEntry>,
    pub leader_commit: u64,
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
        let Some(node) = self.nodes.get_mut(&id) else {
            return false;
        };
        let request = node.start_election();
        let quorum = node.quorum();
        let mut votes = 1;
        for other in self.nodes.values_mut() {
            if other.id != id && other.request_vote(&request) {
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
