//! Replication contract (H31): quorum commit, failover and read index.
//!
//! The host provides the network and durable log; this reference group fixes
//! how entries commit, how a new leader is chosen and when reads are safe.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub index: u64,
    pub term: u64,
    pub payload: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replica {
    pub id: u32,
    pub log: Vec<LogEntry>,
    pub alive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplicationGroup {
    pub leader: u32,
    replicas: BTreeMap<u32, Replica>,
    commit_index: u64,
    term: u64,
}

impl ReplicationGroup {
    pub fn new(leader: u32, ids: impl IntoIterator<Item = u32>) -> Self {
        let mut replicas = BTreeMap::new();
        for id in ids {
            replicas.insert(
                id,
                Replica {
                    id,
                    log: Vec::new(),
                    alive: true,
                },
            );
        }
        Self {
            leader,
            replicas,
            commit_index: 0,
            term: 1,
        }
    }

    pub fn quorum(&self) -> usize {
        self.replicas.len() / 2 + 1
    }

    pub fn commit_index(&self) -> u64 {
        self.commit_index
    }

    pub fn replica(&self, id: u32) -> Option<&Replica> {
        self.replicas.get(&id)
    }

    pub fn fail(&mut self, id: u32) {
        if let Some(replica) = self.replicas.get_mut(&id) {
            replica.alive = false;
        }
    }

    pub fn heal(&mut self, id: u32) {
        if let Some(replica) = self.replicas.get_mut(&id) {
            replica.alive = true;
        }
    }

    fn alive_count(&self) -> usize {
        self.replicas.values().filter(|replica| replica.alive).count()
    }

    /// Append on the leader and commit once a quorum has the entry.
    pub fn append(&mut self, payload: impl Into<String>) -> Result<u64, String> {
        let leader = self
            .replicas
            .get(&self.leader)
            .ok_or_else(|| "replication: unknown leader".to_string())?;
        if !leader.alive {
            return Err("replication: leader is down".to_string());
        }
        let index = leader.log.len() as u64 + 1;
        let entry = LogEntry {
            index,
            term: self.term,
            payload: payload.into(),
        };
        let leader_log = {
            let leader = self
                .replicas
                .get_mut(&self.leader)
                .expect("leader checked above");
            leader.log.push(entry);
            leader.log.clone()
        };
        for replica in self.replicas.values_mut() {
            if replica.id == self.leader || !replica.alive {
                continue;
            }
            // Catch the follower up to the leader's log, including any entries
            // that were appended while the follower was down.
            replica.log = leader_log.clone();
        }
        let acked = self
            .replicas
            .values()
            .filter(|replica| {
                replica.alive
                    && replica
                        .log
                        .last()
                        .is_some_and(|last| last.index >= index)
            })
            .count();
        if acked >= self.quorum() {
            self.commit_index = self.commit_index.max(index);
            Ok(self.commit_index)
        } else {
            Err(format!("replication: quorum not reached ({acked}/{})", self.quorum()))
        }
    }

    /// Promote the live replica with the longest log; committed entries stay.
    pub fn promote(&mut self) -> Result<u32, String> {
        let candidate = self
            .replicas
            .values()
            .filter(|replica| replica.alive)
            .max_by_key(|replica| (replica.log.len(), replica.id))
            .map(|replica| replica.id)
            .ok_or_else(|| "replication: no live replica".to_string())?;
        self.leader = candidate;
        self.term += 1;
        Ok(candidate)
    }

    /// A read is safe only while a quorum is alive.
    pub fn read_index(&self) -> Option<u64> {
        if self.alive_count() >= self.quorum() {
            Some(self.commit_index)
        } else {
            None
        }
    }

    pub fn entries(&self, id: u32) -> Vec<&LogEntry> {
        self.replicas
            .get(&id)
            .map(|replica| replica.log.iter().collect())
            .unwrap_or_default()
    }
}
