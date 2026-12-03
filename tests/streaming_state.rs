use dendro_ir::scalar::Value;
use dendro_ir::streaming::{MemoryStateStore, StateKey, StateStore, Watermark};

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

