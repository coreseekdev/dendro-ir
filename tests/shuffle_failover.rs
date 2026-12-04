//! H26: shuffle partitions, backpressure, worker liveness and failover resume.

use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::scalar::Value;
use dendro_ir::schedule::NodeId;
use dendro_ir::shuffle::{ShuffleStore, WorkerHealth};
use dendro_ir::vm::Chunk;

fn chunk(value: i64) -> ArrowChunk {
    ArrowChunk::from_value_chunk(&Chunk::new(vec![vec![Value::Int(value)]]).unwrap()).unwrap()
}

#[test]
fn partitions_are_written_once_and_read_idempotently() {
    let mut store = ShuffleStore::new();
    assert_eq!(store.write(1, 0, chunk(10)).expect("write"), 1);
    assert_eq!(store.write(1, 1, chunk(20)).expect("write"), 1);
    assert_eq!(store.written(1), vec![0, 1]);
    assert!(store.is_complete(1, 2));
    assert_eq!(store.read(1, 0).len(), 1);
    assert_eq!(store.read(1, 0).len(), 1, "retry sees the same chunk");
    assert_eq!(store.pending_chunks(1), 2);

    store.write(1, 2, chunk(30)).expect("write");
    assert!(store.is_complete(1, 3));
    store.ack(1);
    assert!(store.is_acked(1));
    assert!(store.write(1, 3, chunk(40)).is_err(), "epoch is sealed");
}

#[test]
fn backpressure_blocks_until_the_reader_consumes() {
    let mut store = ShuffleStore::new().with_max_in_flight(2);
    assert!(store.write(1, 0, chunk(1)).is_ok());
    assert!(store.write(1, 1, chunk(2)).is_ok());
    let error = store.write(1, 2, chunk(3)).expect_err("saturated");
    assert!(error.contains("backpressure"), "{error}");
    assert_eq!(store.in_flight(), 2);
    store.read(1, 0);
    assert!(store.write(1, 2, chunk(3)).is_ok(), "credit released by read");
}

#[test]
fn worker_health_expires_silent_nodes() {
    let mut health = WorkerHealth::new();
    health.beat(NodeId(0), 100);
    health.beat(NodeId(1), 200);
    health.beat(NodeId(2), 300);
    assert_eq!(health.alive(320, 60), vec![NodeId(2)]);
    assert_eq!(health.expired(320, 60), vec![NodeId(0), NodeId(1)]);
    health.beat(NodeId(0), 320);
    assert_eq!(health.alive(320, 60), vec![NodeId(0), NodeId(2)]);
    assert!(health.remove(NodeId(1)));
    assert_eq!(health.expired(320, 60), Vec::<NodeId>::new());
}

#[test]
fn a_failed_writer_resumes_the_remaining_partitions() {
    let mut store = ShuffleStore::new();
    // First attempt writes two of four partitions, then the task dies.
    store.write(7, 0, chunk(1)).expect("partition 0");
    store.write(7, 1, chunk(2)).expect("partition 1");
    assert_eq!(store.written(7), vec![0, 1]);

    // A restarted writer continues at partition 2; earlier partitions are
    // untouched and still readable.
    store.write(7, 2, chunk(3)).expect("resume 2");
    store.write(7, 3, chunk(4)).expect("resume 3");
    assert!(store.is_complete(7, 4));

    let total: usize = (0..4)
        .flat_map(|partition| store.read(7, partition))
        .map(|chunk| chunk.len())
        .sum();
    assert_eq!(total, 4, "no loss and no duplicate after failover");
    let reread: usize = (0..4)
        .flat_map(|partition| store.read(7, partition))
        .map(|chunk| chunk.len())
        .sum();
    assert_eq!(reread, 4, "retry is idempotent");
}
