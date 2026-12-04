//! Transaction protocol contract (H24): timestamp oracle, global snapshot and
//! two-phase commit with recoverable decisions.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimestampOracle {
    next_ts: u64,
    reserved_until: u64,
    batch: u64,
}

impl TimestampOracle {
    pub fn new(batch: u64) -> Self {
        Self {
            next_ts: 1,
            reserved_until: 1,
            batch: batch.max(1),
        }
    }

    pub fn next_timestamp(&mut self) -> u64 {
        if self.next_ts >= self.reserved_until {
            self.reserved_until = self.next_ts.saturating_add(self.batch);
        }
        let timestamp = self.next_ts;
        self.next_ts += 1;
        timestamp
    }

    /// Highest timestamp already handed out; persist this to avoid reuse.
    pub fn watermark(&self) -> u64 {
        self.next_ts - 1
    }

    /// Restore from a persisted watermark; time never moves backwards.
    pub fn restore(&mut self, watermark: u64) -> Result<(), String> {
        if watermark < self.watermark() {
            return Err(format!("tso: watermark {watermark} is behind {}", self.watermark()));
        }
        self.next_ts = watermark + 1;
        self.reserved_until = self.next_ts;
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobalSnapshot {
    pub ts: u64,
    pub branches: BTreeMap<String, u64>,
}

impl GlobalSnapshot {
    pub fn new(ts: u64, branches: BTreeMap<String, u64>) -> Self {
        Self { ts, branches }
    }

    /// A commit is visible when it is not newer than the snapshot.
    pub fn visible(&self, commit_ts: u64) -> bool {
        commit_ts <= self.ts
    }

    pub fn branch_visible(&self, branch: &str, commit_ts: u64) -> bool {
        self.branches
            .get(branch)
            .is_none_or(|head| commit_ts <= *head && commit_ts <= self.ts)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Commit,
    Abort,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Participant {
    pub name: String,
    pub prepared: bool,
    pub decision: Option<Decision>,
}

impl Participant {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            prepared: false,
            decision: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TwoPhaseCommit {
    pub participants: Vec<Participant>,
    pub decision: Option<Decision>,
}

impl TwoPhaseCommit {
    pub fn new(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            participants: names.into_iter().map(Participant::new).collect(),
            decision: None,
        }
    }

    /// Prepare every participant; false when the vote cannot succeed.
    pub fn prepare(&mut self) -> bool {
        if self.participants.is_empty() {
            return false;
        }
        for participant in &mut self.participants {
            participant.prepared = true;
        }
        true
    }

    pub fn decide(&mut self, decision: Decision) -> Result<(), String> {
        if decision == Decision::Commit
            && !self.participants.iter().all(|participant| participant.prepared)
        {
            return Err("2pc: cannot commit before all participants prepared".to_string());
        }
        self.decision = Some(decision);
        Ok(())
    }

    /// Deliver the coordinator decision to prepared participants.
    pub fn deliver(&mut self) -> usize {
        let Some(decision) = self.decision else {
            return 0;
        };
        let mut delivered = 0;
        for participant in &mut self.participants {
            if participant.prepared && participant.decision.is_none() {
                participant.decision = Some(decision);
                delivered += 1;
            }
        }
        delivered
    }

    /// Recovery: replay the logged decision to prepared participants.
    pub fn recover(&mut self, decision: Decision) -> usize {
        if self.decision.is_none() {
            self.decision = Some(decision);
        }
        self.deliver()
    }

    pub fn all_decided(&self) -> bool {
        self.participants
            .iter()
            .all(|participant| participant.decision.is_some())
    }
}
