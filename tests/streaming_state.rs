use dendro_ir::scalar::Value;
use dendro_ir::streaming::{MemoryStateStore, StateKey, StateStore, StreamingRanking, StreamingSpec, Watermark};

#[test]
fn watermark_advances_monotonically_and_flags_late_rows() {
    let mut watermark = Watermark::new();
    assert_eq!(watermark.current(), None);
    assert!(watermark.advance(100));
    assert!(!watermark.advance(90), "watermark never goes backwards");
    assert_eq!(watermark.current(), Some(100));

    assert!(watermark.is_late(80, 0));
    assert!(!watermark.is_late(80, 30), "within the allowed lag");
    assert!(watermark.is_late(60, 30));
    assert!(!watermark.is_late(100, 0));
}

#[test]
fn state_ttl_expires_old_keys_and_survives_checkpoint() {
    let mut store = MemoryStateStore::new();
    let old = StateKey::new(1, b"old".to_vec());
    let fresh = StateKey::new(1, b"fresh".to_vec());
    store.put_at(old.clone(), Value::Int(1), 1_000);
    store.put_at(fresh.clone(), Value::Int(2), 5_000);

    let epoch = store.checkpoint();
    assert_eq!(store.expire(5_500, 3_000), 1, "only the old key expires");
    assert_eq!(store.get(&old), None);
    assert_eq!(store.get(&fresh), Some(&Value::Int(2)));
    assert_eq!(store.len(), 1);

    // TTL bookkeeping is part of the checkpoint: restoring revives the key and
    // its timestamp so it can expire again on the same schedule.
    store.restore(epoch).expect("restore");
    assert_eq!(store.get(&old), Some(&Value::Int(1)));
    assert_eq!(store.timestamp(&old), Some(1_000));
    assert_eq!(store.expire(5_500, 3_000), 1);
    assert_eq!(store.get(&old), None);

    // Overwriting through `put` clears the timestamp: the entry no longer ages.
    store.put_at(old.clone(), Value::Int(3), 1_000);
    store.put(old.clone(), Value::Int(4));
    assert_eq!(store.timestamp(&old), None);
    assert_eq!(store.expire(6_000, 10_000), 0, "fresh stays within TTL");
}

#[test]
fn state_store_checkpoints_and_restores() {
    let mut store = MemoryStateStore::new();
    let key = StateKey::new(7, b"k".to_vec());
    store.put(key.clone(), Value::Int(1));
    assert_eq!(store.get(&key), Some(&Value::Int(1)));

    let epoch = store.checkpoint();
    assert_eq!(epoch, 1);
    store.put(key.clone(), Value::Int(2));
    assert_eq!(store.get(&key), Some(&Value::Int(2)));

    store.restore(epoch).expect("restore");
    assert_eq!(store.get(&key), Some(&Value::Int(1)));
    assert_eq!(store.epoch(), epoch);

    store.remove(&key);
    assert_eq!(store.get(&key), None);
    assert!(store.restore(99).is_err(), "unknown epoch");
}

#[test]
fn ranking_state_continues_across_batches_and_restores() {
    use dendro_ir::streaming::RankingState;

    let mut state = RankingState::new();
    assert_eq!(state.next(b"A"), 1);
    assert_eq!(state.next(b"B"), 1);
    assert_eq!(state.next(b"A"), 2);
    assert_eq!(state.count(b"A"), 2);

    let snapshot = state.snapshot();
    assert_eq!(state.next(b"A"), 3);
    state.restore(snapshot);
    assert_eq!(state.count(b"A"), 2);
    assert_eq!(state.next(b"A"), 3, "restored state re-emits the same rank");
}


#[test]
fn streaming_ranking_continues_and_drops_late_rows() {
    use dendro_ir::streaming::StreamingRanking;

    let mut ranking = StreamingRanking::new(10);
    assert_eq!(ranking.push(b"A", 100), Some(1));
    assert_eq!(ranking.push(b"B", 101), Some(1));
    assert_eq!(ranking.push(b"A", 102), Some(2));
    assert_eq!(ranking.push(b"A", 50), None, "late row");
    assert_eq!(ranking.dropped_late(), 1);
    assert_eq!(ranking.watermark(), Some(102));

    let snapshot = ranking.checkpoint();
    assert_eq!(ranking.push(b"A", 200), Some(3));
    ranking.restore(snapshot);
    assert_eq!(ranking.push(b"A", 201), Some(3), "restored rank continues");
}

#[test]
fn late_rows_go_to_a_side_output_with_spec_lag() {
    let mut ranking = StreamingRanking::from_spec(StreamingSpec {
        watermark_lag_ms: 30,
        ..StreamingSpec::default()
    });
    let mut late = Vec::new();
    assert_eq!(ranking.push_with_side_output(b"p", 100, &mut late), Some(1));
    assert_eq!(ranking.push_with_side_output(b"p", 60, &mut late), None);
    assert_eq!(ranking.push_with_side_output(b"p", 80, &mut late), Some(2));
    assert_eq!(late, vec![60]);
    assert_eq!(ranking.dropped_late(), 1);
}

#[test]
fn retractions_update_keyed_state() {
    use dendro_ir::streaming::{apply_retraction, Retraction};

    let mut store = MemoryStateStore::new();
    let key = StateKey::new(1, b"k".to_vec());
    apply_retraction(
        &mut store,
        &Retraction::Insert {
            key: key.clone(),
            value: Value::Int(5),
        },
    );
    assert_eq!(store.get(&key), Some(&Value::Int(5)));
    apply_retraction(&mut store, &Retraction::Delete { key: key.clone() });
    assert_eq!(store.get(&key), None);
}


#[test]
fn frame_state_slides_rows_and_groups_across_batches() {
    use dendro_ir::streaming::{FrameAgg, FrameState};
    use dendro_ir::window::FrameMode;

    let mut rows = FrameState::new(FrameMode::Rows, 1);
    assert_eq!(rows.push(1, 10), FrameAgg { sum: 10, count: 1 });
    assert_eq!(rows.push(2, 20), FrameAgg { sum: 30, count: 2 });
    assert_eq!(rows.push(3, 30), FrameAgg { sum: 50, count: 2 });

    let mut groups = FrameState::new(FrameMode::Groups, 1);
    assert_eq!(groups.push(10, 1), FrameAgg { sum: 1, count: 1 });
    assert_eq!(groups.push(10, 2), FrameAgg { sum: 3, count: 2 });
    assert_eq!(groups.push(20, 4), FrameAgg { sum: 7, count: 3 });
    assert_eq!(groups.push(30, 8), FrameAgg { sum: 12, count: 2 });
}

#[test]
fn retracting_sum_applies_inserts_and_deletes() {
    use dendro_ir::streaming::{RetractingSum, Retraction};

    let mut sum = RetractingSum::new();
    let key = StateKey::new(1, b"k".to_vec());
    assert_eq!(
        sum.apply(&Retraction::Insert { key: key.clone(), value: Value::Int(5) }),
        5
    );
    assert_eq!(
        sum.apply(&Retraction::Insert { key: StateKey::new(1, b"j".to_vec()), value: Value::Int(7) }),
        12
    );
    assert_eq!(sum.apply(&Retraction::Delete { key: key.clone() }), 7);
    assert_eq!(sum.apply(&Retraction::Delete { key }), 7, "missing delete is a no-op");
}

