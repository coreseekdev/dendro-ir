//! Storage lifecycle contract (H16): segmented main/delta data, online
//! compaction, GC horizon, encodings and checksums.
//!
//! The host owns files and IO.  This module fixes the states and invariants a
//! host must expose so plans, compaction jobs and GC can be reasoned about.

use std::collections::{BTreeMap, VecDeque};

use crate::plan_key::fnv1a64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    Main,
    Delta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    Plain,
    Dictionary,
    Rle,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Segment {
    pub id: u64,
    pub kind: SegmentKind,
    pub rows: u64,
    pub min_commit: i64,
    pub max_commit: i64,
    pub encoding: Encoding,
    pub checksum: u64,
}

impl Segment {
    pub fn new(
        id: u64,
        kind: SegmentKind,
        rows: u64,
        min_commit: i64,
        max_commit: i64,
        encoding: Encoding,
        checksum: u64,
    ) -> Self {
        Self {
            id,
            kind,
            rows,
            min_commit,
            max_commit,
            encoding,
            checksum,
        }
    }

    /// True when a snapshot at commit can still need this segment.
    pub fn covers(&self, commit: i64) -> bool {
        commit >= self.min_commit && commit <= self.max_commit
    }
}

/// FNV-1a over the physical bytes; hosts with stronger requirements can use a
/// different digest as long as the contract (detect torn/corrupt files) holds.
pub fn checksum(bytes: &[u8]) -> u64 {
    fnv1a64(bytes)
}

pub fn verify_checksum(bytes: &[u8], expected: u64) -> Result<(), String> {
    let actual = checksum(bytes);
    if actual == expected {
        Ok(())
    } else {
        Err(format!("segment checksum mismatch: {actual:016x} != {expected:016x}"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionPhase {
    Pending,
    Merging,
    Swapped,
    Done,
}

/// An online compaction job.  Merging is idempotent: a restart re-runs from
/// the recorded phase rather than from scratch.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompactionJob {
    pub id: u64,
    pub inputs: Vec<u64>,
    pub output: u64,
    pub phase: CompactionPhase,
    pub merged: Option<Segment>,
}

impl CompactionJob {
    pub fn new(id: u64, inputs: Vec<u64>, output: u64) -> Self {
        Self {
            id,
            inputs,
            output,
            phase: CompactionPhase::Pending,
            merged: None,
        }
    }

    /// Build the merged segment from the inputs.  Safe to call again after a
    /// restart: the result is a pure function of the input segments.
    pub fn merge(&mut self, set: &SegmentSet) -> Result<&Segment, String> {
        if self.phase == CompactionPhase::Done || self.phase == CompactionPhase::Swapped {
            return self
                .merged
                .as_ref()
                .ok_or_else(|| "compaction: swapped without output".to_string());
        }
        let mut rows = 0u64;
        let mut min_commit = i64::MAX;
        let mut max_commit = i64::MIN;
        let mut checksum = fnv1a64(b"compaction");
        for id in &self.inputs {
            let segment = set
                .segment(*id)
                .ok_or_else(|| format!("compaction: missing input segment {id}"))?;
            rows += segment.rows;
            min_commit = min_commit.min(segment.min_commit);
            max_commit = max_commit.max(segment.max_commit);
            checksum = fnv1a64(&[
                checksum.to_le_bytes(),
                segment.checksum.to_le_bytes(),
            ]
            .concat());
        }
        if self.inputs.is_empty() {
            return Err("compaction: no inputs".to_string());
        }
        self.merged = Some(Segment::new(
            self.output,
            SegmentKind::Main,
            rows,
            min_commit,
            max_commit,
            Encoding::Plain,
            checksum,
        ));
        self.phase = CompactionPhase::Merging;
        Ok(self.merged.as_ref().expect("merged") )
    }

    /// Atomically replace inputs with the merged segment in the segment set.
    pub fn swap(&mut self, set: &mut SegmentSet) -> Result<u64, String> {
        if self.phase != CompactionPhase::Merging {
            return Err(format!("compaction: swap in phase {:?}", self.phase));
        }
        let merged = self
            .merged
            .clone()
            .ok_or_else(|| "compaction: swap without merged segment".to_string())?;
        for id in &self.inputs {
            set.remove(*id);
        }
        set.insert(merged.clone());
        self.phase = CompactionPhase::Swapped;
        Ok(merged.id)
    }

    pub fn finish(&mut self) {
        if self.phase == CompactionPhase::Swapped {
            self.phase = CompactionPhase::Done;
        }
    }

    pub fn is_done(&self) -> bool {
        self.phase == CompactionPhase::Done
    }
}

/// Background compaction queue.  The scheduler advances one job by one phase
/// per `step`, so a host maintenance thread can interleave it with queries
/// instead of blocking GC on a full merge.
#[derive(Clone, Debug, Default)]
pub struct CompactionScheduler {
    queue: VecDeque<CompactionJob>,
    completed: Vec<u64>,
    failed: Vec<u64>,
}

impl CompactionScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a job unless the same output is already queued.
    pub fn enqueue(&mut self, job: CompactionJob) -> bool {
        if self
            .queue
            .iter()
            .any(|queued| queued.output == job.output)
        {
            return false;
        }
        self.queue.push_back(job);
        true
    }

    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    pub fn completed(&self) -> &[u64] {
        &self.completed
    }

    pub fn failed(&self) -> &[u64] {
        &self.failed
    }

    pub fn is_idle(&self) -> bool {
        self.queue.is_empty()
    }

    /// Advance the front job by one phase.  Returns the output id when a job
    /// finishes.  A failed job is dropped and recorded in `failed`.
    pub fn step(&mut self, set: &mut SegmentSet) -> Result<Option<u64>, String> {
        let Some(mut job) = self.queue.pop_front() else {
            return Ok(None);
        };
        let mut finished = None;
        let outcome = match job.phase {
            CompactionPhase::Pending => job.merge(set).map(|_| ()),
            CompactionPhase::Merging => job.swap(set).map(|_| ()),
            CompactionPhase::Swapped => {
                job.finish();
                finished = Some(job.output);
                Ok(())
            }
            CompactionPhase::Done => {
                finished = Some(job.output);
                Ok(())
            }
        };
        match outcome {
            Ok(()) => {
                if let Some(output) = finished {
                    self.completed.push(output);
                } else {
                    self.queue.push_front(job);
                }
                Ok(finished)
            }
            Err(error) => {
                self.failed.push(job.id);
                Err(error)
            }
        }
    }

    /// Advance at most `budget` phases, returning the outputs that completed.
    pub fn run(
        &mut self,
        set: &mut SegmentSet,
        budget: usize,
    ) -> Result<Vec<u64>, String> {
        let mut done = Vec::new();
        for _ in 0..budget {
            if self.queue.is_empty() {
                break;
            }
            if let Some(output) = self.step(set)? {
                done.push(output);
            }
        }
        Ok(done)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SegmentSet {
    segments: BTreeMap<u64, Segment>,
}

impl SegmentSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, segment: Segment) {
        self.segments.insert(segment.id, segment);
    }

    pub fn remove(&mut self, id: u64) -> Option<Segment> {
        self.segments.remove(&id)
    }

    pub fn segment(&self, id: u64) -> Option<&Segment> {
        self.segments.get(&id)
    }

    pub fn segment_mut(&mut self, id: u64) -> Option<&mut Segment> {
        self.segments.get_mut(&id)
    }

    pub fn len(&self) -> usize {
        self.segments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    pub fn segments(&self) -> impl Iterator<Item = &Segment> {
        self.segments.values()
    }

    /// Segments a snapshot at commit still needs.
    pub fn relevant(&self, commit: i64) -> Vec<&Segment> {
        self.segments
            .values()
            .filter(|segment| segment.covers(commit))
            .collect()
    }

    /// Drop data fully below the GC horizon.  The newest main segment is kept
    /// as the base even when it is older, because later deltas build on it.
    pub fn collect_garbage(&mut self, safe_point: i64) -> usize {
        let base = self
            .segments
            .values()
            .filter(|segment| segment.kind == SegmentKind::Main)
            .max_by_key(|segment| segment.max_commit)
            .map(|segment| segment.id);
        let before = self.segments.len();
        self.segments.retain(|id, segment| {
            segment.max_commit >= safe_point || Some(*id) == base
        });
        before - self.segments.len()
    }
}
