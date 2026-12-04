//! H52: CDC ordering/replay and external table projection.

use std::collections::BTreeMap;

use dendro_ir::connectors::{
    map_projection, CdcOp, CdcRecord, CdcSink, CdcSource, ExternalReader, ExternalSchema,
    InMemoryExternalTable, MemoryCdcSink,
};
use dendro_ir::meta::SqlType;
use dendro_ir::scalar::Value;

fn event(offset: u64) -> CdcRecord {
    CdcRecord {
        offset,
        op: CdcOp::Insert,
        table: "orders".into(),
        key: offset as i64,
        before: None,
        after: Some(vec![Value::Int(offset as i64)]),
    }
}

#[test]
fn cdc_sink_enforces_order_and_source_replays_after_offset() {
    let mut sink = MemoryCdcSink::new();
    sink.emit(event(1)).expect("first");
    assert!(sink.emit(event(3)).is_err(), "gap");
    sink.emit(event(2)).expect("second");
    assert_eq!(sink.committed(), 2);
    assert_eq!(sink.records().len(), 2);

    let source = CdcSource::new(sink.records().to_vec());
    let replay = source.replay_from(1);
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].offset, 2);
}

#[test]
fn external_table_projects_columns_and_maps_into_local_schema() {
    let schema = ExternalSchema {
        name: "s3://bucket/orders".into(),
        columns: vec![
            ("id".into(), SqlType::Int { bits: 64, signed: true }),
            ("name".into(), SqlType::Text { max: None, padded: false }),
        ],
    };
    let mut table = InMemoryExternalTable::new(
        schema.clone(),
        vec![vec![Value::Int(1), Value::Text("a".into())]],
    );
    let rows = table.read(&["name"]).expect("read");
    assert_eq!(rows, vec![vec![Value::Text("a".into())]]);
    assert!(table.read(&["missing"]).is_err());

    let local = BTreeMap::from([("name".to_string(), 1usize)]);
    assert_eq!(map_projection(&schema, &local, &["name"]).expect("map"), vec![1]);
    assert!(map_projection(&schema, &local, &["id"]).is_err());
}
