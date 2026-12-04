//! H42: commit log, segment payload and crash-loop data plane.

use dendro_ir::disk::{FileId, MemoryDisk};
use dendro_ir::file_backend::{CommitRecord, FileBackend, SegmentPayload};
use dendro_ir::scalar::Value;

#[test]
fn commit_and_segment_logs_recover() {
    let disk = MemoryDisk::new();
    let mut backend = FileBackend::new(disk.clone());
    backend
        .append_commit(&CommitRecord {
            id: 1,
            branch: "main".into(),
            parents: vec![],
            at_ms: 10,
        })
        .expect("commit");
    backend
        .append_segment(&SegmentPayload {
            segment: 7,
            rows: vec![vec![Value::Int(1), Value::Text("a".into())], vec![Value::Int(2), Value::Null]],
        })
        .expect("segment");

    let mut reopened = FileBackend::new(backend.disk().clone());
    let recovered = reopened.recover().expect("recover");
    assert_eq!(recovered.commits.len(), 1);
    assert_eq!(recovered.commits[0].branch, "main");
    assert_eq!(recovered.segments.len(), 1);
    assert_eq!(recovered.segments[0].rows.len(), 2);
    assert_eq!(recovered.segments[0].rows[0][1], Value::Text("a".into()));
}

#[test]
fn a_torn_segment_tail_is_ignored() {
    let disk = MemoryDisk::new();
    let mut backend = FileBackend::new(disk.clone());
    for segment in 1..=3 {
        backend
            .append_segment(&SegmentPayload {
                segment,
                rows: vec![vec![Value::Int(segment as i64)]],
            })
            .expect("segment");
    }
    let mut torn = backend.disk().clone();
    let len = torn.len(FileId(5));
    torn.truncate(FileId(5), len - 4);
    let mut reopened = FileBackend::new(torn);
    let recovered = reopened.recover().expect("recover");
    assert_eq!(recovered.segments.len(), 2);
    assert_eq!(recovered.segments[1].segment, 2);
}

#[test]
fn repeated_truncations_always_recover_a_prefix() {
    let disk = MemoryDisk::new();
    let mut backend = FileBackend::new(disk.clone());
    for key in 0..8 {
        backend
            .append(dendro_ir::wal::WalRecord::Insert {
                table: 1,
                key,
                commit: key + 1,
                row: vec![Value::Int(key)],
            })
            .expect("append");
    }
    let full = backend.disk().clone();
    let len = full.len(FileId(1));
    for cut in 0..=len {
        let mut torn = full.clone();
        torn.truncate(FileId(1), cut);
        let mut reopened = FileBackend::new(torn);
        let recovered = reopened.recover().expect("recover");
        assert!(recovered.lsn <= 8);
        for key in 0..recovered.lsn as i64 {
            assert_eq!(
                recovered.storage.row_at(1, key, 10),
                Some(vec![Value::Int(key)])
            );
        }
    }
}
