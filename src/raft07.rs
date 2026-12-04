//! `raft 0.7`-compatible RawNode subset (H48).
//!
//! The environment cannot resolve the external `raft` crate offline, so this
//! module mirrors the single-node RawNode lifecycle (campaign / propose /
//! ready / advance) that hosts use.  Swapping in `raft 0.7` only requires
//! mapping these calls to its RawNode and Storage traits.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub id: u32,
    pub election_tick: u64,
    pub heartbeat_tick: u64,
}

impl Config {
    pub fn new(id: u32) -> Self {
        Self {
            id,
            election_tick: 10,
            heartbeat_tick: 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub index: u64,
    pub term: u64,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ready {
    pub entries: Vec<Entry>,
    pub committed_index: u64,
    pub is_leader: bool,
}

#[derive(Clone, Debug)]
pub struct RawNode {
    config: Config,
    term: u64,
    voted_for: Option<u32>,
    leader: Option<u32>,
    log: Vec<Entry>,
    committed: u64,
    applied: u64,
    pending: Vec<Entry>,
}

impl RawNode {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            term: 0,
            voted_for: None,
            leader: None,
            log: Vec::new(),
            committed: 0,
            applied: 0,
            pending: Vec::new(),
        }
    }

    pub fn campaign(&mut self) {
        self.term += 1;
        self.voted_for = Some(self.config.id);
        self.leader = Some(self.config.id);
    }

    pub fn is_leader(&self) -> bool {
        self.leader == Some(self.config.id)
    }

    pub fn term(&self) -> u64 {
        self.term
    }

    pub fn propose(&mut self, data: impl Into<Vec<u8>>) -> Result<u64, String> {
        if !self.is_leader() {
            return Err("raft: not the leader".to_string());
        }
        let index = self.log.len() as u64 + 1;
        let entry = Entry {
            index,
            term: self.term,
            data: data.into(),
        };
        self.pending.push(entry);
        Ok(index)
    }

    pub fn ready(&self) -> Ready {
        Ready {
            entries: self.pending.clone(),
            committed_index: self
                .pending
                .last()
                .map_or(self.committed, |entry| entry.index),
            is_leader: self.is_leader(),
        }
    }

    pub fn advance(&mut self, ready: Ready) {
        for entry in ready.entries {
            self.log.push(entry);
        }
        self.committed = self.committed.max(ready.committed_index);
        self.pending.clear();
    }

    pub fn applied(&self) -> u64 {
        self.applied
    }

    pub fn apply_committed(&mut self) -> Vec<Entry> {
        let entries: Vec<Entry> = self
            .log
            .iter()
            .filter(|entry| entry.index > self.applied && entry.index <= self.committed)
            .cloned()
            .collect();
        if let Some(last) = entries.last() {
            self.applied = last.index;
        }
        entries
    }

    pub fn committed_index(&self) -> u64 {
        self.committed
    }
}
