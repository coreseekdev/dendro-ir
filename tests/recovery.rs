//! H21: durable prefix, idempotent replay and checksummed checkpoints.

use dendro_ir::lifecycle::{Encoding, Segment, SegmentKind, SegmentSet};
use dendro_ir::scalar::Value;
use dendro_ir::storage::{MemoryStorage, SnapshotRequest, StorageProvider};
use dendro_ir::wal::{StorageCheckpoint, WalRecord, WriteAheadLog};

fn insert(table: u32, key: i64, commit: i64, value: i64) -> WalRecord {
    WalRecord::Insert {
        table,
        key,
        commit,
        row: vec![Value::Int(value)],
    }
}

fn visible_rows(store: &MemoryStorage) -> usize {
    store
        .scan(&dendro_ir::storage::SnapshotRequest {
            table: 1,
            as_of: Some(i64::MAX),
            retention: None,
            deletion_vector: None,
        })
        .expect("scan")
        .len()
}

#[test]
fn replay_stops_at_the_durable_prefix() {
    let mut wal = WriteAheadLog::new();
    wal.append(insert(1, 1, 1, 10));
    wal.append(insert(1, 2, 2, 20));
    wal.sync();
    wal.append(insert(1, 3, 3, 30));
    assert_eq!(wal.lose_undurable(), 1);

    let mut storage = MemoryStorage::new(0);
    let lsn = wal.replay_into(&mut storage, 0);
    assert_eq!(lsn, 2);
    assert_eq!(storage.row_at(1, 1, 10), Some(vec![Value::Int(10)]));
    assert_eq!(storage.row_at(1, 2, 10), Some(vec![Value::Int(20)]));
    assert_eq!(storage.row_at(1, 3, 10), None, "unsynced tail is gone");
}

#[test]
fn replay_is_idempotent_from_a_checkpoint_lsn() {
    let mut wal = WriteAheadLog::new();
    wal.append(insert(1, 1, 1, 10));
    wal.append(insert(1, 2, 2, 20));
    let mut storage = MemoryStorage::new(0);
    let lsn = wal.replay_into(&mut storage, 0);
    assert_eq!(visible_rows(&storage), 2);

    let again = wal.replay_into(&mut storage, lsn);
    assert_eq!(again, lsn);
    assert_eq!(visible_rows(&storage), 2, "no duplicate rows");
}

#[test]
fn checkpoint_roundtrips_and_detects_corruption() {
    let mut manifest = SegmentSet::new();
    manifest.insert(Segment::new(1, SegmentKind::Delta, 4, 1, 2, Encoding::Plain, 99));
    manifest.insert(Segment::new(2, SegmentKind::Main, 8, 3, 9, Encoding::Dictionary, 7));
    let checkpoint = StorageCheckpoint::new(9, 12, manifest.clone());
    let bytes = checkpoint.encode();
    let decoded = StorageCheckpoint::decode(&bytes).expect("decode");
    assert_eq!(decoded, checkpoint);
    assert_eq!(decoded.manifest.len(), 2);

    let mut corrupt = bytes;
    corrupt[0] ^= 0xff;
    let error = StorageCheckpoint::decode(&corrupt).expect_err("checksum");
    assert!(error.contains("checksum"), "{error}");
}

#[test]
fn recovery_applies_the_checkpoint_then_the_tail() {
    let mut manifest = SegmentSet::new();
    manifest.insert(Segment::new(1, SegmentKind::Main, 2, 1, 2, Encoding::Plain, 5));
    let checkpoint = StorageCheckpoint::new(2, 2, manifest);
    let mut wal = WriteAheadLog::new();
    wal.append(insert(1, 1, 1, 10));
    wal.append(insert(1, 2, 2, 20));
    wal.append(insert(1, 3, 3, 30));
    wal.sync();

    let mut storage = MemoryStorage::new(0);
    let restored = StorageCheckpoint::decode(&checkpoint.encode()).expect("checkpoint");
    wal.replay_into(&mut storage, restored.wal_lsn);
    assert_eq!(storage.row_at(1, 3, 3), Some(vec![Value::Int(30)]));
    let scan = storage
        .scan(&SnapshotRequest {
            table: 1,
            as_of: Some(3),
            retention: None,
            deletion_vector: None,
        })
        .expect("scan after recovery");
    assert_eq!(scan.len(), 1, "only the tail row is replayed here");
}
