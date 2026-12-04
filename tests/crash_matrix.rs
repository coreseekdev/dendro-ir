//! H34: injected write failures leave a recoverable prefix.

use dendro_ir::disk::MemoryDisk;
use dendro_ir::file_backend::FileBackend;
use dendro_ir::scalar::Value;
use dendro_ir::wal::WalRecord;

fn insert(key: i64, commit: i64) -> WalRecord {
    WalRecord::Insert {
        table: 1,
        key,
        commit,
        row: vec![Value::Int(key)],
    }
}

#[test]
fn a_failed_append_keeps_the_durable_prefix() {
    let disk = MemoryDisk::new().with_fail_after(2);
    let mut backend = FileBackend::new(disk);
    assert_eq!(backend.append(insert(1, 1)).expect("append 1"), 1);
    assert_eq!(backend.append(insert(2, 2)).expect("append 2"), 2);
    assert!(backend.append(insert(3, 3)).is_err(), "injected failure");
    assert_eq!(backend.lsn(), 2);
    backend.sync().expect("sync");

    let mut reopened = FileBackend::new(backend.disk().clone());
    let recovered = reopened.recover().expect("recover");
    assert_eq!(recovered.lsn, 2);
    assert_eq!(recovered.storage.row_at(1, 2, 3), Some(vec![Value::Int(2)]));
    assert_eq!(recovered.storage.row_at(1, 3, 3), None);
}
