use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::scalar::Value;
use dendro_ir::vm::Chunk;

#[test]
fn value_chunk_to_arrow_and_back() {
    let chunk = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(2)],
        vec![Value::Text("a".to_string()), Value::Null],
        vec![Value::Bool(true), Value::Bool(false)],
        vec![Value::Float(1.5), Value::Float(2.5)],
        vec![Value::Null, Value::Null],
    ])
    .unwrap();
    let arrow = ArrowChunk::from_value_chunk(&chunk).unwrap();
    assert_eq!(arrow.len(), 2);
    assert_eq!(arrow.batch().num_columns(), 5);
    let back = arrow.to_value_chunk().unwrap();
    assert_eq!(back, chunk);
}

#[test]
fn selection_is_applied() {
    let chunk = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(2), Value::Int(3)],
        vec![
            Value::Text("a".to_string()),
            Value::Text("b".to_string()),
            Value::Text("c".to_string()),
        ],
    ])
    .unwrap();
    let arrow = ArrowChunk::from_value_chunk(&chunk).unwrap();
    let selected = ArrowChunk::new(arrow.batch().clone(), Some(vec![2, 0])).unwrap();
    assert_eq!(selected.len(), 2);
    let values = selected.to_value_chunk().unwrap();
    assert_eq!(
        values.row(0).unwrap(),
        vec![Value::Int(3), Value::Text("c".to_string())]
    );
    assert_eq!(
        values.row(1).unwrap(),
        vec![Value::Int(1), Value::Text("a".to_string())]
    );
}

#[test]
fn mixed_column_types_are_rejected() {
    let chunk = Chunk::new(vec![vec![Value::Int(1), Value::Text("a".to_string())]]).unwrap();
    assert!(ArrowChunk::from_value_chunk(&chunk).is_err());
}
