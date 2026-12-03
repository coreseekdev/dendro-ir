//! H16: compaction state machine, GC horizon, checksums and encodings.

use dendro_ir::lifecycle::{
    checksum, verify_checksum, CompactionJob, CompactionPhase, Encoding, Segment, SegmentKind,
    SegmentSet,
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
fn checksums_detect_corruption() {
    let bytes = b"orders:1..100";
    let sum = checksum(bytes);
    verify_checksum(bytes, sum).expect("clean");
    let error = verify_checksum(b"orders:1..101", sum).expect_err("corrupt");
    assert!(error.contains("mismatch"), "{error}");
}
