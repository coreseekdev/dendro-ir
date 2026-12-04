//! H30: prepared statements, cursor pagination, CDC order and external tables.

use dendro_ir::meta::SqlType;
use dendro_ir::protocol::{CdcEvent, CdcOp, CdcStream, ExternalTable, ProtocolSession};
use dendro_ir::scalar::Value;

fn rows(count: usize) -> Vec<Vec<Value>> {
    (0..count).map(|index| vec![Value::Int(index as i64)]).collect()
}

#[test]
fn prepared_statement_executes_into_a_paged_cursor() {
    let mut session = ProtocolSession::new();
    let statement = session.prepare("select * from t where a = ? and b = ?");
    assert_eq!(statement.param_count, 2);

    let mut cursor = session
        .execute(statement.id, &[Value::Int(1), Value::Int(2)], rows(5))
        .expect("execute");
    assert_eq!(cursor.remaining(), 5);
    assert_eq!(cursor.fetch(2).len(), 2);
    assert_eq!(cursor.fetch(10).len(), 3);
    assert_eq!(cursor.remaining(), 0);
    assert!(cursor.fetch(10).is_empty());

    let error = session
        .execute(statement.id, &[Value::Int(1)], rows(1))
        .expect_err("missing parameter");
    assert!(error.contains("expects 2"), "{error}");
}

#[test]
fn cdc_stream_rejects_gaps_and_replays_from_an_offset() {
    let mut stream = CdcStream::new();
    let event = |offset: u64| CdcEvent {
        offset,
        op: CdcOp::Insert,
        table: "orders".into(),
        key: offset as i64,
        before: None,
        after: Some(vec![Value::Int(offset as i64)]),
    };
    stream.push(event(1)).expect("first");
    assert!(stream.push(event(3)).is_err(), "gap");
    stream.push(event(2)).expect("fills the gap");
    assert_eq!(stream.next_offset(), 2);
    let replay = stream.drain_from(2);
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].offset, 2);
    assert!(stream.push(event(2)).is_err(), "duplicate");
}

#[test]
fn external_table_projects_names_to_ordinals() {
    let table = ExternalTable::new(
        "s3://bucket/orders",
        vec![
            ("id".to_string(), SqlType::Int { bits: 64, signed: true }),
            ("name".to_string(), SqlType::Text { max: None, padded: false }),
        ],
    );
    assert_eq!(table.project(&["name", "id"]).expect("project"), vec![1, 0]);
    let error = table.project(&["missing"]).expect_err("unknown column");
    assert!(error.contains("unknown column"), "{error}");
}
