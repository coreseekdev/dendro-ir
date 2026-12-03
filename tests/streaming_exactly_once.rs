//! H19: exactly-once offsets and state, gaps, late rows and rescale.

use dendro_ir::stream_exec::{StateBackend, StreamingExecutor};

fn executor() -> StreamingExecutor {
    StreamingExecutor::new(0, StateBackend::Memory)
}

#[test]
fn restart_dedupes_redelivered_offsets_and_keeps_state() {
    let mut first = executor();
    assert!(first.insert(0, 0, b"a", 10, 100).unwrap());
    assert!(first.insert(0, 1, b"a", 20, 101).unwrap());
    let checkpoint = first.checkpoint();
    assert_eq!(checkpoint.offsets.get(&0), Some(&1));
    assert_eq!(checkpoint.state.total, 30);

    assert!(first.insert(0, 2, b"b", 5, 102).unwrap());
    assert_eq!(first.total(), 35);

    let mut restarted = executor();
    restarted.restore(&checkpoint);
    assert_eq!(restarted.total(), 30);
    assert_eq!(restarted.offset(0), Some(1));
    assert_eq!(restarted.watermark(), Some(101));

    // Redelivery of the last committed offset is a no-op.
    assert!(!restarted.insert(0, 1, b"a", 20, 101).unwrap());
    assert_eq!(restarted.total(), 30);
    // The next offset applies exactly once.
    assert!(restarted.insert(0, 2, b"b", 5, 102).unwrap());
    assert_eq!(restarted.total(), 35);
}

#[test]
fn deletes_are_checkpointed_and_not_replayed() {
    let mut ex = executor();
    assert!(ex.insert(0, 0, b"a", 10, 100).unwrap());
    assert!(ex.insert(0, 1, b"b", 5, 101).unwrap());
    assert!(ex.delete(0, 2, b"a", 102).unwrap());
    assert_eq!(ex.total(), 5);
    let checkpoint = ex.checkpoint();

    let mut restored = executor();
    restored.restore(&checkpoint);
    assert_eq!(restored.total(), 5);
    assert!(!restored.delete(0, 2, b"a", 102).unwrap(), "replayed delete");
    assert_eq!(restored.total(), 5);
    assert!(restored.insert(0, 3, b"a", 7, 103).unwrap());
    assert_eq!(restored.total(), 12);
}

#[test]
fn offset_gaps_are_rejected_without_advancing() {
    let mut ex = executor();
    assert!(ex.insert(0, 0, b"a", 1, 10).unwrap());
    let error = ex.insert(0, 2, b"a", 2, 11).expect_err("gap");
    assert!(error.contains("gap"), "{error}");
    assert_eq!(ex.offset(0), Some(0));
    assert_eq!(ex.total(), 1);
}

#[test]
fn late_rows_are_dropped_but_their_offsets_are_consumed() {
    let mut ex = StreamingExecutor::new(30, StateBackend::Memory);
    assert!(ex.insert(0, 0, b"a", 10, 100).unwrap());
    assert!(!ex.insert(0, 1, b"b", 5, 50).unwrap(), "late");
    assert_eq!(ex.offset(0), Some(1));
    assert_eq!(ex.total(), 10);
    assert!(!ex.insert(0, 1, b"b", 5, 50).unwrap(), "redelivery of late row");
    assert!(ex.insert(0, 2, b"b", 7, 130).unwrap());
    assert_eq!(ex.total(), 17);
}

#[test]
fn rescale_carries_state_and_offsets_into_the_new_epoch() {
    let mut ex = executor();
    assert!(ex.insert(0, 0, b"a", 4, 10).unwrap());
    let checkpoint = ex.rescale(1).expect("rescale");
    assert_eq!(checkpoint.rescale_epoch, 1);
    assert_eq!(checkpoint.state.total, 4);
    assert_eq!(checkpoint.offsets.get(&0), Some(&0));

    let mut restored = executor();
    restored.restore(&checkpoint);
    assert!(restored.insert(0, 1, b"b", 6, 11).unwrap());
    assert_eq!(restored.total(), 10);
    assert!(restored.rescale(1).is_err(), "epoch must advance");
    assert!(restored.rescale(2).is_ok());
}
