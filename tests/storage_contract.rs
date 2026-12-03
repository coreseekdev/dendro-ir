//! H2 storage/snapshot contract: as-of visibility, retention, tombstones and
//! deletion vectors over the reference memory provider.

use dendro_ir::payload::ScanSpec;
use dendro_ir::scalar::Value;
use dendro_ir::storage::{
    DeletionVector, MemoryStorage, Retention, SnapshotRequest, StorageError, StorageProvider,
};

fn row(value: i64) -> Vec<Value> {
    vec![Value::Int(value)]
}

fn request(table: u32, as_of: Option<i64>) -> SnapshotRequest {
    SnapshotRequest {
        table,
        as_of,
        retention: None,
        deletion_vector: None,
    }
}

#[test]
fn as_of_hides_rows_inserted_later() {
    let mut storage = MemoryStorage::new(0);
    storage.insert(1, 10, 5, row(10));
    storage.insert(1, 20, 10, row(20));

    assert_eq!(storage.scan(&request(1, Some(4))).unwrap(), Vec::<Vec<Value>>::new());
    assert_eq!(storage.scan(&request(1, Some(7))).unwrap(), vec![row(10)]);
    assert_eq!(storage.scan(&request(1, Some(10))).unwrap(), vec![row(10), row(20)]);
    assert_eq!(storage.scan(&request(1, None)).unwrap(), vec![row(10), row(20)]);
}

#[test]
fn tombstones_hide_rows_from_their_commit() {
    let mut storage = MemoryStorage::new(0);
    storage.insert(1, 10, 5, row(10));
    storage.insert(1, 20, 10, row(20));
    storage.delete(1, 10, 20);

    assert_eq!(storage.scan(&request(1, Some(15))).unwrap(), vec![row(10), row(20)]);
    assert_eq!(
        storage.scan(&request(1, Some(20))).unwrap(),
        vec![row(20)],
        "the tombstone is visible at its commit"
    );
}

#[test]
fn snapshots_before_retention_are_rejected() {
    let mut storage = MemoryStorage::new(10);
    storage.insert(1, 10, 5, row(10));

    let error = storage
        .scan(&request(1, Some(5)))
        .expect_err("expired snapshot");
    assert_eq!(
        error,
        StorageError::SnapshotExpired {
            as_of: 5,
            retention_start: 10
        }
    );
    assert!(storage.scan(&request(1, Some(10))).is_ok());
    assert_eq!(storage.gc_horizon(), 10);

    // A plan-level retention override is honoured too.
    let mut strict = request(1, Some(7));
    strict.retention = Some(Retention { start: 8 });
    assert!(matches!(
        storage.scan(&strict).unwrap_err(),
        StorageError::SnapshotExpired { .. }
    ));
}

#[test]
fn deletion_vectors_hide_recorded_keys() {
    let mut storage = MemoryStorage::new(0);
    storage.insert(1, 10, 5, row(10));
    storage.insert(1, 20, 5, row(20));
    storage.record_deletion(7, 20);

    let mut with_vector = request(1, None);
    with_vector.deletion_vector = Some(DeletionVector { id: 7 });
    assert_eq!(storage.scan(&with_vector).unwrap(), vec![row(10)]);

    let mut other_vector = request(1, None);
    other_vector.deletion_vector = Some(DeletionVector { id: 8 });
    assert_eq!(storage.scan(&other_vector).unwrap(), vec![row(10), row(20)]);
}

#[test]
fn scan_spec_maps_to_a_snapshot_request() {
    let spec = ScanSpec::new(3)
        .with_snapshot(9)
        .with_retention_start(4)
        .with_deletion_vector(2);
    let request = SnapshotRequest::from_spec(&spec);
    assert_eq!(request.table, 3);
    assert_eq!(request.as_of, Some(9));
    assert_eq!(request.retention, Some(Retention { start: 4 }));
    assert_eq!(request.deletion_vector, Some(DeletionVector { id: 2 }));
}

#[test]
fn unknown_tables_and_checkpoint_regressions_are_errors() {
    let mut storage = MemoryStorage::new(0);
    assert_eq!(
        storage.scan(&request(99, None)).unwrap_err(),
        StorageError::UnknownTable(99)
    );
    storage.checkpoint(10).unwrap();
    assert_eq!(storage.checkpointed(), 10);
    assert!(matches!(
        storage.checkpoint(9).unwrap_err(),
        StorageError::Unsupported(_)
    ));
}
