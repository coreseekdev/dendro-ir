//! H49.1-H49.4: object disk, multipart, manifest/cache, retry and recovery.

use dendro_ir::disk::FileId;
use dendro_ir::fault::RetryPolicy;
use dendro_ir::file_backend::FileBackend;
use dendro_ir::lifecycle::SegmentSet;
use dendro_ir::object_store::{
    MemoryObjectClient, ObjectClient, ObjectDisk, ObjectManifest, ReadCache,
    RetryingObjectClient,
};
use dendro_ir::scalar::Value;
use dendro_ir::wal::{StorageCheckpoint, WalRecord};

#[test]
fn object_disk_roundtrips_and_checks_etags() {
    let client = MemoryObjectClient::new();
    let mut disk = ObjectDisk::new(client, "tenant");
    dendro_ir::disk::Disk::append(&mut disk, FileId(1), b"hello").expect("append");
    assert_eq!(dendro_ir::disk::Disk::read(&disk, FileId(1)).expect("read"), b"hello");
    assert!(dendro_ir::disk::Disk::sync(&mut disk, FileId(1)).is_ok());
    dendro_ir::disk::Disk::remove(&mut disk, FileId(1)).expect("delete");
    assert!(dendro_ir::disk::Disk::read(&disk, FileId(1)).is_err());

    disk.client_mut().corrupt_next_etag();
    dendro_ir::disk::Disk::write_atomic(&mut disk, FileId(2), b"data").expect("write");
    let error = dendro_ir::disk::Disk::read(&disk, FileId(2)).expect_err("checksum");
    assert!(error.to_string().contains("checksum"), "{error}");
}

#[test]
fn multipart_completion_and_missing_part_failure() {
    let client = MemoryObjectClient::new();
    let mut disk = ObjectDisk::new(client, "tenant");
    let payload = b"abcdefghij";
    disk.put_large("tenant/big", payload, 4).expect("multipart");
    assert_eq!(
        disk.client().get("tenant/big").expect("get"),
        payload.to_vec()
    );

    let upload = disk.client_mut().begin_multipart("tenant/broken").expect("begin");
    disk.client_mut().upload_part(&upload, 1, b"a").expect("part 1");
    disk.client_mut().upload_part(&upload, 3, b"c").expect("part 3");
    let error = disk.client_mut().complete_multipart(&upload).expect_err("gap");
    assert!(error.to_string().contains("missing part"), "{error}");
    disk.client_mut().abort_multipart(&upload).expect("abort");
}

#[test]
fn manifest_pointer_falls_back_to_the_previous_generation() {
    let client = MemoryObjectClient::new();
    let mut manifest = ObjectManifest::new(client.clone(), "p");
    manifest.write(b"one").expect("one");
    manifest.write(b"two").expect("two");
    assert_eq!(manifest.read().expect("read"), Some(b"two".to_vec()));

    // Delete the newest manifest object; the pointer still names it.
    manifest.client_mut().delete("p/manifest/2").expect("delete");
    assert_eq!(manifest.read().expect("fallback"), Some(b"one".to_vec()));
}

#[test]
fn read_cache_evicts_the_least_recently_used() {
    let mut cache = ReadCache::new(2);
    cache.put("a", vec![1]);
    cache.put("b", vec![2]);
    assert_eq!(cache.get("a"), Some(vec![1]));
    cache.put("c", vec![3]);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.get("b"), None, "b was least recently used");
    assert_eq!(cache.get("a"), Some(vec![1]));
    cache.invalidate("a");
    assert_eq!(cache.get("a"), None);
}

#[test]
fn retrying_client_survives_transient_failures_but_not_permanent() {
    let mut client = MemoryObjectClient::new();
    client.fail_next(2);
    let mut retrying = RetryingObjectClient::new(client, RetryPolicy::new(3, 0));
    assert!(retrying.put("k", b"v").is_ok());

    let mut client = MemoryObjectClient::new();
    client.fail_next(5);
    let mut retrying = RetryingObjectClient::new(client, RetryPolicy::new(2, 0));
    assert!(retrying.put("k", b"v").is_err());
}

#[test]
fn file_backend_recovers_over_object_storage() {
    let client = MemoryObjectClient::new();
    let disk = ObjectDisk::new(client, "store");
    let mut backend = FileBackend::new(disk);
    backend
        .append(WalRecord::Insert {
            table: 1,
            key: 1,
            commit: 1,
            row: vec![Value::Int(10)],
        })
        .expect("append");
    backend.sync().expect("sync");
    backend
        .write_checkpoint(StorageCheckpoint::new(1, 0, SegmentSet::new()))
        .expect("checkpoint");

    let reopened_disk = ObjectDisk::new(backend.disk().client().clone(), "store");
    let mut reopened = FileBackend::new(reopened_disk);
    let recovered = reopened.recover().expect("recover");
    assert_eq!(recovered.storage.row_at(1, 1, 2), Some(vec![Value::Int(10)]));
    assert_eq!(recovered.checkpoint.map(|cp| cp.commit), Some(1));
}
