//! H16: compaction state machine, GC horizon, checksums and encodings.

use dendro_ir::scalar::Value;
use dendro_ir::storage::MemoryStorage;
use dendro_ir::lifecycle::{
    checksum, verify_checksum, CompactionJob, CompactionPhase, CompactionScheduler, Encoding,
    Segment, SegmentKind, SegmentSet,
};

fn segment(id: u64, kind: SegmentKind, rows: u64, min: i64, max: i64) -> Segment {
    Segment::new(id, kind, rows, min, max, Encoding::Plain, id * 7)
}

#[test]
fn compaction_merges_deltas_into_a_main_segment() {
    let mut set = SegmentSet::new();
    set.insert(segment(1, SegmentKind::Delta, 10, 1, 2));
    set.insert(segment(2, SegmentKind::Delta, 5, 3, 4));
    set.insert(segment(3, SegmentKind::Main, 100, 0, 10));

    let mut job = CompactionJob::new(9, vec![1, 2], 10);
    assert_eq!(job.phase, CompactionPhase::Pending);
    let merged = job.merge(&set).expect("merge").clone();
    assert_eq!(job.phase, CompactionPhase::Merging);
    assert_eq!(merged.kind, SegmentKind::Main);
    assert_eq!(merged.rows, 15);
    assert_eq!((merged.min_commit, merged.max_commit), (1, 4));

    assert_eq!(job.swap(&mut set).expect("swap"), 10);
    assert_eq!(job.phase, CompactionPhase::Swapped);
    assert!(set.segment(1).is_none() && set.segment(2).is_none());
    assert!(set.segment(10).is_some());
    job.finish();
    assert!(job.is_done());
    assert_eq!(set.relevant(2).len(), 2, "base main plus merged segment");
}

#[test]
fn merge_is_idempotent_after_a_restart() {
    let mut set = SegmentSet::new();
    set.insert(segment(1, SegmentKind::Delta, 4, 1, 1));
    set.insert(segment(2, SegmentKind::Delta, 6, 2, 2));
    let mut job = CompactionJob::new(1, vec![1, 2], 3);
    let first = job.merge(&set).expect("merge").clone();
    let second = job.merge(&set).expect("merge again").clone();
    assert_eq!(first, second, "recomputed output is stable");
    assert!(job.merge(&set).is_ok());

    let mut early = CompactionJob::new(2, vec![1], 4);
    assert!(early.swap(&mut set).is_err(), "cannot swap before merge");
}

#[test]
fn gc_drops_expired_deltas_but_keeps_the_base_main_segment() {
    let mut set = SegmentSet::new();
    set.insert(segment(1, SegmentKind::Main, 100, 0, 10));
    set.insert(segment(2, SegmentKind::Delta, 5, 11, 12));
    set.insert(segment(3, SegmentKind::Delta, 5, 13, 14));

    assert_eq!(set.collect_garbage(13), 1, "only the delta below the horizon");
    assert!(set.segment(1).is_some(), "base main retained");
    assert!(set.segment(2).is_none());
    assert!(set.segment(3).is_some());

    assert_eq!(set.collect_garbage(100), 1, "second delta now expired");
    assert_eq!(set.len(), 1, "base main is still the rebuild root");
}

#[test]
fn compaction_progress_survives_a_restart() {
    let mut set = SegmentSet::new();
    set.insert(segment(1, SegmentKind::Delta, 4, 1, 1));
    set.insert(segment(2, SegmentKind::Delta, 6, 2, 2));
    let mut job = CompactionJob::new(7, vec![1, 2], 8);
    job.merge(&set).expect("merge");
    assert_eq!(job.phase, CompactionPhase::Merging);

    let set_json = serde_json::to_string(&set).expect("set");
    let job_json = serde_json::to_string(&job).expect("job");
    let mut set: SegmentSet = serde_json::from_str(&set_json).expect("set back");
    let mut job: CompactionJob = serde_json::from_str(&job_json).expect("job back");
    assert_eq!(job.phase, CompactionPhase::Merging);

    job.swap(&mut set).expect("swap after restart");
    job.finish();
    assert!(job.is_done());
    assert!(set.segment(8).is_some());
}

#[test]
fn storage_gc_compacts_its_manifest() {
    let mut store = MemoryStorage::new(0);
    store.insert(1, 1, 1, vec![Value::Int(1)]);
    store.insert(1, 2, 2, vec![Value::Int(2)]);
    store.insert(2, 1, 3, vec![Value::Int(3)]);
    assert_eq!(store.manifest().len(), 2, "one delta per table");
    let table_one = store
        .manifest()
        .segments()
        .find(|segment| segment.rows == 2)
        .expect("table 1 delta");
    assert_eq!(table_one.kind, SegmentKind::Delta);
    assert_eq!((table_one.min_commit, table_one.max_commit), (1, 2));

    // The table-1 delta is below the horizon: GC schedules a job but does not
    // block on the merge.
    assert_eq!(store.gc(2), 0, "no versions become unreadable");
    assert_eq!(store.pending_compactions(), 1);
    assert!(
        store
            .manifest()
            .segments()
            .all(|segment| segment.kind == SegmentKind::Delta),
        "metadata stays a delta until the scheduler runs"
    );

    // The host maintenance loop advances one phase at a time.
    assert!(store.tick_compaction(1).expect("merge step").is_empty());
    assert_eq!(store.pending_compactions(), 1);
    assert!(store.tick_compaction(1).expect("swap step").is_empty());
    let completed = store.tick_compaction(1).expect("finish step");
    assert_eq!(completed.len(), 1);
    assert_eq!(store.pending_compactions(), 0);

    let manifest = store.manifest();
    assert!(
        manifest
            .segments()
            .any(|segment| segment.kind == SegmentKind::Main
                && segment.rows == 2
                && segment.max_commit == 2),
        "delta compacted into main: {manifest:?}"
    );
    assert!(
        manifest
            .segments()
            .any(|segment| segment.kind == SegmentKind::Delta && segment.max_commit == 3),
        "newer delta kept"
    );

    // Writes after compaction start a fresh delta rather than reviving the
    // segment that was swapped out.
    store.insert(1, 3, 4, vec![Value::Int(4)]);
    assert_eq!(store.manifest().len(), 3);
    assert!(
        store
            .manifest()
            .segments()
            .any(|segment| segment.kind == SegmentKind::Delta && segment.max_commit == 4)
    );
}

#[test]
fn scheduler_advances_one_phase_per_step() {
    let mut set = SegmentSet::new();
    set.insert(segment(1, SegmentKind::Delta, 2, 1, 1));
    set.insert(segment(2, SegmentKind::Delta, 3, 2, 2));
    let mut scheduler = CompactionScheduler::new();
    assert!(scheduler.enqueue(CompactionJob::new(5, vec![1, 2], 6)));
    assert!(!scheduler.enqueue(CompactionJob::new(5, vec![1, 2], 6)), "duplicate output");
    assert_eq!(scheduler.pending(), 1);

    assert_eq!(scheduler.step(&mut set).expect("merge"), None);
    assert_eq!(set.len(), 2, "merge does not swap yet");
    assert_eq!(scheduler.step(&mut set).expect("swap"), None);
    assert!(set.segment(6).is_some());
    assert_eq!(scheduler.step(&mut set).expect("finish"), Some(6));
    assert!(scheduler.is_idle());
    assert_eq!(scheduler.completed(), &[6]);
}

#[test]
fn scheduler_drops_a_job_with_missing_inputs() {
    let mut set = SegmentSet::new();
    let mut scheduler = CompactionScheduler::new();
    scheduler.enqueue(CompactionJob::new(7, vec![99], 8));
    let error = scheduler.step(&mut set).expect_err("missing segment");
    assert!(error.contains("missing input"), "{error}");
    assert_eq!(scheduler.pending(), 0);
    assert_eq!(scheduler.failed(), &[7]);
}

#[test]
fn checksums_detect_corruption() {
    let bytes = b"orders:1..100";
    let sum = checksum(bytes);
    verify_checksum(bytes, sum).expect("clean");
    let error = verify_checksum(b"orders:1..101", sum).expect_err("corrupt");
    assert!(error.contains("mismatch"), "{error}");
}
