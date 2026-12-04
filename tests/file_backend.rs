//! H34: framed WAL, checkpoint generation and crash recovery.

use dendro_ir::disk::{FileId, MemoryDisk, StdDisk};
use dendro_ir::file_backend::FileBackend;
use dendro_ir::lifecycle::SegmentSet;
use dendro_ir::scalar::Value;
use dendro_ir::wal::{StorageCheckpoint, WalRecord};

fn insert(key: i64, commit: i64, value: i64) -> WalRecord {
    WalRecord::Insert {
        table: 1,
        key,
        commit,
        row: vec![Value::Int(value)],
    }
}

#[test]
fn append_sync_checkpoint_and_recover() {
    let disk = MemoryDisk::new();
    let mut backend = FileBackend::new(disk.clone());
    backend.append(insert(1, 1, 10)).expect("append");
    backend.append(insert(2, 2, 20)).expect("append");
    backend.sync().expect("sync");
    backend
        .write_checkpoint(StorageCheckpoint::new(2, 0, SegmentSet::new()))
        .expect("checkpoint");
    assert_eq!(backend.lsn(), 2);

    let mut reopened = FileBackend::new(backend.disk().clone());
    let recovered = reopened.recover().expect("recover");
    assert_eq!(recovered.lsn, 2);
    assert_eq!(recovered.checkpoint.map(|cp| cp.commit), Some(2));
    assert_eq!(recovered.storage.row_at(1, 1, 3), Some(vec![Value::Int(10)]));
    assert_eq!(recovered.storage.row_at(1, 2, 3), Some(vec![Value::Int(20)]));
}

#[test]
fn a_torn_tail_is_discarded() {
    let disk = MemoryDisk::new();
    let mut backend = FileBackend::new(disk.clone());
    backend.append(insert(1, 1, 10)).expect("append");
    backend.append(insert(2, 2, 20)).expect("append");
    backend.sync().expect("sync");
    let mut torn = backend.disk().clone();
    torn.truncate(FileId(1), torn.len(FileId(1)) - 3);

    let mut reopened = FileBackend::new(torn);
    let recovered = reopened.recover().expect("recover");
    assert_eq!(recovered.lsn, 1, "only the complete frame is replayed");
    assert!(recovered.truncated_bytes > 0);
    assert_eq!(recovered.storage.row_at(1, 1, 3), Some(vec![Value::Int(10)]));
    assert_eq!(recovered.storage.row_at(1, 2, 3), None);
}

#[test]
fn a_corrupt_new_manifest_falls_back_to_the_previous_one() {
    let disk = MemoryDisk::new();
    let mut backend = FileBackend::new(disk.clone());
    backend.append(insert(1, 1, 10)).expect("append");
    backend
        .write_checkpoint(StorageCheckpoint::new(1, 0, SegmentSet::new()))
        .expect("checkpoint 1");
    backend.append(insert(2, 2, 20)).expect("append");
    backend
        .write_checkpoint(StorageCheckpoint::new(2, 0, SegmentSet::new()))
        .expect("checkpoint 2");

    backend.disk_mut().overwrite(FileId(3), vec![0xde, 0xad]);
    let mut reopened = FileBackend::new(backend.disk().clone());
    let recovered = reopened.recover().expect("recover");
    assert_eq!(recovered.checkpoint.map(|cp| cp.commit), Some(1));
}

#[test]
fn std_disk_roundtrips_a_checkpoint() {
    let root = std::env::temp_dir().join("dendro-h34-test");
    let _ = std::fs::remove_dir_all(&root);
    let disk = StdDisk::new(&root).expect("std disk");
    let mut backend = FileBackend::new(disk);
    backend.append(insert(1, 1, 10)).expect("append");
    backend.sync().expect("sync");
    backend
        .write_checkpoint(StorageCheckpoint::new(1, 0, SegmentSet::new()))
        .expect("checkpoint");

    let mut reopened = FileBackend::new(StdDisk::new(&root).expect("reopen"));
    let recovered = reopened.recover().expect("recover");
    assert_eq!(recovered.storage.row_at(1, 1, 2), Some(vec![Value::Int(10)]));
    let _ = std::fs::remove_dir_all(&root);
}
