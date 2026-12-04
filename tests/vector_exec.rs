//! H23: vectorized join/aggregate/sort and spill equivalence.

use dendro_ir::scalar::Value;
use dendro_ir::vector::{aggregate, hash_join, sort, AggKind, SpillManager};
use dendro_ir::vm::Chunk;

fn chunk(rows: Vec<Vec<Value>>) -> Chunk {
    let width = rows.first().map_or(0, Vec::len);
    let mut columns = vec![Vec::new(); width];
    for row in rows {
        for (index, value) in row.into_iter().enumerate() {
            columns[index].push(value);
        }
    }
    Chunk::new(columns).unwrap()
}

#[test]
fn hash_join_matches_a_nested_loop_join() {
    let left = [chunk(vec![
        vec![Value::Int(1), Value::Text("a".into())],
        vec![Value::Int(2), Value::Text("b".into())],
    ])];
    let right = [chunk(vec![
        vec![Value::Int(2), Value::Int(200)],
        vec![Value::Int(3), Value::Int(300)],
    ])];

    let joined = &hash_join(&left, &right, 0, 0).expect("join")[0];
    assert_eq!(joined.len(), 1);
    assert_eq!(joined.row(0).unwrap(), vec![
        Value::Int(2),
        Value::Text("b".into()),
        Value::Int(2),
        Value::Int(200),
    ]);
}

#[test]
fn aggregate_matches_row_wise_reference() {
    let input = [chunk(vec![
        vec![Value::Int(1), Value::Int(10)],
        vec![Value::Int(1), Value::Int(20)],
        vec![Value::Int(2), Value::Int(5)],
    ])];
    let aggregates = [
        (AggKind::Sum, 1),
        (AggKind::Count, 1),
        (AggKind::Min, 1),
        (AggKind::Max, 1),
        (AggKind::Avg, 1),
    ];
    let out = &aggregate(&input, &[0], &aggregates).expect("aggregate")[0];
    assert_eq!(out.len(), 2);
    let mut rows: Vec<Vec<Value>> = (0..out.len()).map(|row| out.row(row).unwrap()).collect();
    rows.sort_by_key(|row| row[0].as_i64().unwrap());
    assert_eq!(rows[0][0], Value::Int(1));
    assert_eq!(rows[0][1], Value::Float(30.0));
    assert_eq!(rows[0][2], Value::Int(2));
    assert_eq!(rows[0][3], Value::Int(10));
    assert_eq!(rows[0][4], Value::Int(20));
    assert_eq!(rows[0][5], Value::Float(15.0));
    assert_eq!(rows[1][1], Value::Float(5.0));
}

#[test]
fn sort_is_stable_and_supports_descending() {
    let input = [chunk(vec![
        vec![Value::Int(2), Value::Text("a".into())],
        vec![Value::Int(1), Value::Text("b".into())],
        vec![Value::Int(2), Value::Text("c".into())],
    ])];
    let out = &sort(&input, 0, true).expect("sort")[0];
    assert_eq!(out.row(0).unwrap()[0], Value::Int(2));
    assert_eq!(out.row(0).unwrap()[1], Value::Text("a".into()));
    assert_eq!(out.row(1).unwrap()[1], Value::Text("c".into()));
    assert_eq!(out.row(2).unwrap()[0], Value::Int(1));
}

#[test]
fn spill_preserves_every_row_for_aggregation() {
    let rows: Vec<Vec<Value>> = (0..100)
        .map(|index| vec![Value::Int(index % 4), Value::Int(1)])
        .collect();
    let batches: Vec<Chunk> = rows.chunks(10).map(|batch| chunk(batch.to_vec())).collect();

    let mut spill = SpillManager::new(25);
    for batch in &batches {
        spill.push(batch.clone());
    }
    assert!(spill.spilled_rows() > 0);
    let drained = spill.drain();
    let total: usize = drained.iter().map(Chunk::len).sum();
    assert_eq!(total, 100, "spill loses nothing");

    let aggregated = &aggregate(&drained, &[0], &[(AggKind::Count, 1)]).expect("aggregate")[0];
    assert_eq!(aggregated.len(), 4);
    let counts: Vec<i64> = (0..aggregated.len())
        .map(|row| aggregated.row(row).unwrap()[1].as_i64().unwrap())
        .collect();
    assert!(counts.iter().all(|count| *count == 25));
}
