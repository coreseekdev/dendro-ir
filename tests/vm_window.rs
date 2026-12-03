use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{Chunk, ChunkSource, FlowControl, Runtime, Sink, Vm, VmError};

struct Fixed {
    chunks: Vec<Chunk>,
    next: usize,
}

impl ChunkSource for Fixed {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        let chunk = self.chunks.get(self.next).cloned();
        self.next += 1;
        Ok(chunk)
    }
}

struct FixedRuntime(Vec<Chunk>);

impl Runtime for FixedRuntime {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(Fixed {
            chunks: self.0.clone(),
            next: 0,
        }))
    }

    fn filter(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Collect(Vec<Chunk>);

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        self.0.push(chunk);
        Ok(FlowControl::Continue)
    }
}

fn plan(payload: Vec<u32>) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let window = fragment.add_operator(ExecOp::Window);
    fragment.operator_mut(window).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(window).payload = payload;
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(window, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

fn run(payload: Vec<u32>, chunk: Chunk) -> Vec<Vec<Value>> {
    let mut runtime = FixedRuntime(vec![chunk]);
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan(payload), FragmentId(0), &mut runtime, &mut sink)
        .expect("window");
    sink.0
        .iter()
        .flat_map(|chunk| (0..chunk.len()).map(move |row| chunk.row(row).unwrap()))
        .collect()
}

fn chunk() -> Chunk {
    Chunk::new(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(2), Value::Int(2)],
        vec![Value::Int(10), Value::Int(20), Value::Int(30), Value::Int(40)],
    ])
    .unwrap()
}

#[test]
fn row_number_restarts_per_partition() {
    // partition by column 0, order by column 1 ascending, row_number
    let rows = run(vec![1, 0, 1, 1, 1, 0], chunk());
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0][2], Value::Int(1));
    assert_eq!(rows[1][2], Value::Int(2));
    assert_eq!(rows[2][2], Value::Int(1));
    assert_eq!(rows[3][2], Value::Int(2));
}

#[test]
fn rank_keeps_peers_and_dense_rank_does_not() {
    // partition by column 0, order by column 0 (all peers inside a partition)
    let chunk = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(2)],
        vec![Value::Int(7), Value::Int(8), Value::Int(9)],
    ])
    .unwrap();

    let rank = run(vec![1, 0, 1, 0, 1, 1], chunk.clone());
    assert_eq!(rank[0][2], Value::Int(1));
    assert_eq!(rank[1][2], Value::Int(1));

    let dense = run(vec![1, 0, 1, 0, 1, 2], chunk);
    assert_eq!(dense[0][2], Value::Int(1));
    assert_eq!(dense[1][2], Value::Int(1));
}

#[test]
fn nulls_sort_last_ascending() {
    let chunk = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(1)],
        vec![Value::Int(1), Value::Null, Value::Int(2)],
    ])
    .unwrap();
    let rows = run(vec![1, 0, 1, 1, 1, 0], chunk);
    assert_eq!(rows[0][1], Value::Int(1));
    assert_eq!(rows[1][1], Value::Int(2));
    assert_eq!(rows[2][1], Value::Null);
    assert_eq!(rows[2][2], Value::Int(3), "NULL is ordered last");
}

#[test]
fn nulls_sort_first_descending() {
    let chunk = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(1)],
        vec![Value::Int(1), Value::Null, Value::Int(2)],
    ])
    .unwrap();
    let rows = run(vec![1, 0, 1, 1, 0, 0], chunk);
    assert_eq!(rows[0][1], Value::Null);
    assert_eq!(rows[1][1], Value::Int(2));
    assert_eq!(rows[2][1], Value::Int(1));
}

#[test]
fn rank_skips_gaps_and_dense_rank_does_not() {
    let chunk = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(1)],
        vec![Value::Int(10), Value::Int(10), Value::Int(20)],
    ])
    .unwrap();
    let rank = run(vec![1, 0, 1, 1, 1, 1], chunk.clone());
    assert_eq!(rank[0][2], Value::Int(1));
    assert_eq!(rank[1][2], Value::Int(1));
    assert_eq!(rank[2][2], Value::Int(3), "rank skips the tied position");

    let dense = run(vec![1, 0, 1, 1, 1, 2], chunk);
    assert_eq!(dense[2][2], Value::Int(2), "dense_rank does not skip");
}

#[test]
fn null_partition_keys_group_together() {
    let chunk = Chunk::new(vec![
        vec![Value::Null, Value::Null, Value::Int(1)],
        vec![Value::Int(5), Value::Int(6), Value::Int(7)],
    ])
    .unwrap();
    // partition by col0, order by col1, row_number
    let rows = run(vec![1, 0, 1, 1, 1, 0], chunk);
    assert_eq!(rows[0][1], Value::Int(5));
    assert_eq!(rows[1][1], Value::Int(6));
    assert_eq!(rows[1][2], Value::Int(2), "NULLs are one partition");
    assert_eq!(rows[2][1], Value::Int(7));
    assert_eq!(rows[2][2], Value::Int(1), "new partition restarts");
}

#[test]
fn empty_input_produces_no_chunks() {
    let chunk = Chunk::new(vec![vec![]]).unwrap();
    let mut runtime = FixedRuntime(vec![chunk]);
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan(vec![1, 0, 1, 1, 1, 0]), FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    let rows: usize = sink.0.iter().map(|chunk| chunk.len()).sum();
    assert_eq!(rows, 0);
}

// ---------------------------------------------------------------------------
// Frames, NTILE, LAG/LEAD and framed aggregates.
// ---------------------------------------------------------------------------

const ROWS: u32 = 1;
const RANGE: u32 = 2;
const GROUPS: u32 = 3;
const UNBOUNDED_PRECEDING: u32 = 0;
const PRECEDING: u32 = 1;
const CURRENT_ROW: u32 = 2;
const FOLLOWING: u32 = 3;
const NO_ARG: u32 = u32::MAX;

fn window_spec(
    partition: &[u32],
    order: &[(u32, bool)],
    function: u32,
    frame: (u32, u32, u32, u32, u32),
    arg: u32,
    offset: u32,
) -> Vec<u32> {
    let mut payload = vec![partition.len() as u32];
    payload.extend_from_slice(partition);
    payload.push(order.len() as u32);
    for (column, ascending) in order {
        payload.push(*column);
        payload.push(u32::from(*ascending));
    }
    payload.push(function);
    payload.push(frame.0);
    payload.extend([frame.1, frame.2, frame.3, frame.4]);
    payload.push(arg);
    payload.push(offset);
    payload
}

fn window_spec_ex(
    partition: &[u32],
    order: &[(u32, bool)],
    function: u32,
    frame: (u32, u32, u32, u32, u32),
    arg: u32,
    offset: u32,
    exclude: u32,
) -> Vec<u32> {
    let mut payload = window_spec(partition, order, function, frame, arg, offset);
    payload.push(exclude);
    payload
}

fn ints(values: &[i64]) -> Chunk {
    Chunk::new(vec![values.iter().map(|v| Value::Int(*v)).collect()]).unwrap()
}

fn two_columns(left: &[Value], right: &[Value]) -> Chunk {
    Chunk::new(vec![left.to_vec(), right.to_vec()]).unwrap()
}

#[test]
fn sum_uses_the_default_running_frame() {
    let payload = window_spec(&[0], &[(1, true)], 7, (RANGE, UNBOUNDED_PRECEDING, 0, CURRENT_ROW, 0), 1, 1);
    let rows = run(payload, two_columns(&vec![Value::Int(1); 3], &[Value::Int(10), Value::Int(20), Value::Int(30)]));
    assert_eq!(rows[0][2], Value::Int(10));
    assert_eq!(rows[1][2], Value::Int(30));
    assert_eq!(rows[2][2], Value::Int(60));
}

#[test]
fn rows_frame_bounds_are_positional() {
    let chunk = two_columns(&vec![Value::Int(1); 3], &[Value::Int(10), Value::Int(20), Value::Int(30)]);
    let preceding = window_spec(&[0], &[(1, true)], 7, (ROWS, PRECEDING, 1, CURRENT_ROW, 0), 1, 1);
    let rows = run(preceding, chunk.clone());
    assert_eq!(rows[0][2], Value::Int(10));
    assert_eq!(rows[1][2], Value::Int(30));
    assert_eq!(rows[2][2], Value::Int(50));

    let following = window_spec(&[0], &[(1, true)], 7, (ROWS, CURRENT_ROW, 0, FOLLOWING, 1), 1, 1);
    let rows = run(following, chunk);
    assert_eq!(rows[0][2], Value::Int(30));
    assert_eq!(rows[1][2], Value::Int(50));
    assert_eq!(rows[2][2], Value::Int(30));
}

#[test]
fn range_frame_keeps_peers_together() {
    let payload = window_spec(&[0], &[(1, true)], 7, (RANGE, UNBOUNDED_PRECEDING, 0, CURRENT_ROW, 0), 1, 1);
    let rows = run(payload, two_columns(&vec![Value::Int(1); 3], &[Value::Int(10), Value::Int(10), Value::Int(20)]));
    assert_eq!(rows[0][2], Value::Int(20), "peers share the running total");
    assert_eq!(rows[1][2], Value::Int(20));
    assert_eq!(rows[2][2], Value::Int(40));
}

#[test]
fn groups_frame_counts_peer_groups() {
    let chunk = two_columns(
        &vec![Value::Int(1); 4],
        &[Value::Int(10), Value::Int(10), Value::Int(20), Value::Int(30)],
    );
    let payload = window_spec(&[0], &[(1, true)], 7, (GROUPS, PRECEDING, 1, CURRENT_ROW, 0), 1, 1);
    let rows = run(payload, chunk);
    assert_eq!(rows[2][2], Value::Int(40), "groups 0..=1");
    assert_eq!(rows[3][2], Value::Int(50), "groups 1..=2");
}

#[test]
fn ntile_distributes_the_remainder_to_the_first_buckets() {
    let payload = window_spec(
        &[0],
        &[(1, true)],
        3,
        (RANGE, UNBOUNDED_PRECEDING, 0, CURRENT_ROW, 0),
        NO_ARG,
        3,
    );
    let rows = run(payload, two_columns(&vec![Value::Int(1); 5], &[Value::Int(1), Value::Int(2), Value::Int(3), Value::Int(4), Value::Int(5)]));
    let buckets: Vec<Value> = rows.iter().map(|row| row[2].clone()).collect();
    assert_eq!(buckets, vec![Value::Int(1), Value::Int(1), Value::Int(2), Value::Int(2), Value::Int(3)]);
}

#[test]
fn lag_and_lead_read_neighbouring_rows() {
    let chunk = two_columns(&vec![Value::Int(1); 3], &[Value::Int(10), Value::Int(20), Value::Int(30)]);
    let lag = window_spec(&[0], &[(1, true)], 4, (RANGE, UNBOUNDED_PRECEDING, 0, CURRENT_ROW, 0), 1, 1);
    let rows = run(lag, chunk.clone());
    assert_eq!(rows[0][2], Value::Null);
    assert_eq!(rows[1][2], Value::Int(10));
    assert_eq!(rows[2][2], Value::Int(20));

    let lead = window_spec(&[0], &[(1, true)], 5, (RANGE, UNBOUNDED_PRECEDING, 0, CURRENT_ROW, 0), 1, 2);
    let rows = run(lead, chunk);
    assert_eq!(rows[0][2], Value::Int(30));
    assert_eq!(rows[1][2], Value::Null);
    assert_eq!(rows[2][2], Value::Null);
}

#[test]
fn framed_aggregates_cover_count_sum_avg_min_max() {
    let chunk = two_columns(&vec![Value::Int(1); 3], &[Value::Int(10), Value::Int(20), Value::Int(30)]);
    let frame = (RANGE, UNBOUNDED_PRECEDING, 0, CURRENT_ROW, 0);
    let avg = run(window_spec(&[0], &[(1, true)], 8, frame, 1, 1), chunk.clone());
    assert_eq!(avg[0][2], Value::Float(10.0));
    assert_eq!(avg[1][2], Value::Float(15.0));
    assert_eq!(avg[2][2], Value::Float(20.0));

    let min = run(window_spec(&[0], &[(1, true)], 9, frame, 1, 1), chunk.clone());
    assert_eq!(min[2][2], Value::Int(10));
    let max = run(window_spec(&[0], &[(1, true)], 10, frame, 1, 1), chunk.clone());
    assert_eq!(max[2][2], Value::Int(30));

    let count = run(window_spec(&[0], &[(1, true)], 6, frame, 1, 1), chunk.clone());
    assert_eq!(count[2][2], Value::Int(3));
    let star = run(window_spec(&[0], &[(1, true)], 6, frame, NO_ARG, 1), chunk);
    assert_eq!(star[2][2], Value::Int(3), "count(*) counts rows, not values");
}

#[test]
fn count_skips_nulls_and_empty_frames_yield_null() {
    let chunk = two_columns(
        &vec![Value::Int(1); 3],
        &[Value::Int(10), Value::Null, Value::Int(30)],
    );
    let frame = (ROWS, UNBOUNDED_PRECEDING, 0, CURRENT_ROW, 0);
    let count = run(window_spec(&[0], &[(1, true)], 6, frame, 1, 1), chunk.clone());
    assert_eq!(count[2][2], Value::Int(2));
    let sum = run(window_spec(&[0], &[(1, true)], 7, frame, 1, 1), chunk);
    assert_eq!(sum[2][2], Value::Int(40));

    // ROWS BETWEEN 1 FOLLOWING AND 1 FOLLOWING is empty for the last row.
    let empty = window_spec(&[0], &[(1, true)], 7, (ROWS, FOLLOWING, 1, FOLLOWING, 1), 1, 1);
    let rows = run(empty, two_columns(&vec![Value::Int(1); 2], &[Value::Int(10), Value::Int(20)]));
    assert_eq!(rows[1][2], Value::Null);
}

#[test]
fn exclude_removes_rows_from_the_frame() {
    let chunk = two_columns(
        &vec![Value::Int(1); 4],
        &[Value::Int(10), Value::Int(10), Value::Int(20), Value::Int(30)],
    );
    let whole = (ROWS, 0, 0, 4, 0);
    let order = [(1u32, true)];

    let sums = |exclude: u32| -> Vec<Value> {
        let payload = window_spec_ex(&[0], &order, 7, whole, 1, 1, exclude);
        run(payload, chunk.clone()).into_iter().map(|row| row[2].clone()).collect()
    };

    assert_eq!(
        sums(0),
        vec![Value::Int(70), Value::Int(70), Value::Int(70), Value::Int(70)]
    );
    assert_eq!(
        sums(1),
        vec![Value::Int(60), Value::Int(60), Value::Int(50), Value::Int(40)],
        "EXCLUDE CURRENT ROW drops one row per frame"
    );
    assert_eq!(
        sums(2),
        vec![Value::Int(50), Value::Int(50), Value::Int(50), Value::Int(40)],
        "EXCLUDE GROUP drops the current row and its peers"
    );
    assert_eq!(
        sums(3),
        vec![Value::Int(60), Value::Int(60), Value::Int(70), Value::Int(70)],
        "EXCLUDE TIES keeps the current row but drops its peers"
    );

    let count = window_spec_ex(&[0], &order, 6, whole, NO_ARG, 1, 1);
    let counts: Vec<Value> = run(count, chunk)
        .into_iter()
        .map(|row| row[2].clone())
        .collect();
    assert_eq!(counts, vec![Value::Int(3); 4], "count(*) also respects exclusion");
}

#[test]
fn frame_start_after_end_is_rejected() {
    let payload = window_spec(&[0], &[(1, true)], 7, (ROWS, FOLLOWING, 1, CURRENT_ROW, 0), 1, 1);
    let mut runtime = FixedRuntime(vec![ints(&[1])]);
    let mut sink = Collect::default();
    let error = Vm::new()
        .execute_dag(&plan(payload), FragmentId(0), &mut runtime, &mut sink)
        .expect_err("start after end");
    assert!(error.contains("frame start is after its end"), "{error}");
}

/// RANGE offsets are values: `n` is encoded as f64 bits after the exclusion.
fn window_spec_value(
    partition: &[u32],
    order: &[(u32, bool)],
    function: u32,
    frame: (u32, u32, f64, u32, f64),
    arg: u32,
    offset: u32,
) -> Vec<u32> {
    let mut payload = vec![partition.len() as u32];
    payload.extend_from_slice(partition);
    payload.push(order.len() as u32);
    for (column, ascending) in order {
        payload.push(*column);
        payload.push(u32::from(*ascending));
    }
    payload.push(function);
    payload.push(frame.0);
    payload.push(frame.1);
    payload.push(0);
    payload.push(frame.3);
    payload.push(0);
    payload.push(arg);
    payload.push(offset);
    payload.push(0);
    for value in [frame.2, frame.4] {
        let bits = value.to_bits();
        payload.extend([bits as u32, (bits >> 32) as u32]);
    }
    payload
}

#[test]
fn range_offsets_follow_values_not_row_counts() {
    let chunk = two_columns(
        &vec![Value::Int(1); 4],
        &[Value::Int(10), Value::Int(20), Value::Int(30), Value::Int(40)],
    );
    let order = [(1u32, true)];
    let preceding = window_spec_value(&[0], &order, 7, (RANGE, PRECEDING, 15.0, CURRENT_ROW, 0.0), 1, 1);
    let sums: Vec<Value> = run(preceding, chunk.clone())
        .into_iter()
        .map(|row| row[2].clone())
        .collect();
    assert_eq!(
        sums,
        vec![Value::Int(10), Value::Int(30), Value::Int(50), Value::Int(70)]
    );

    let following = window_spec_value(&[0], &order, 7, (RANGE, CURRENT_ROW, 0.0, FOLLOWING, 15.0), 1, 1);
    let sums: Vec<Value> = run(following, chunk)
        .into_iter()
        .map(|row| row[2].clone())
        .collect();
    assert_eq!(
        sums,
        vec![Value::Int(30), Value::Int(50), Value::Int(70), Value::Int(40)]
    );
}

#[test]
fn range_offsets_respect_descending_order() {
    let chunk = two_columns(
        &vec![Value::Int(1); 4],
        &[Value::Int(10), Value::Int(20), Value::Int(30), Value::Int(40)],
    );
    let payload = window_spec_value(&[0], &[(1, false)], 7, (RANGE, PRECEDING, 15.0, CURRENT_ROW, 0.0), 1, 1);
    let rows = run(payload, chunk);
    // Sorted descending: 40, 30, 20, 10.  PRECEDING looks at larger values.
    assert_eq!(rows[0][1], Value::Int(40));
    assert_eq!(rows[0][2], Value::Int(40), "nothing precedes 40");
    assert_eq!(rows[1][2], Value::Int(70), "40 + 30");
    assert_eq!(rows[2][2], Value::Int(50), "30 + 20");
    assert_eq!(rows[3][2], Value::Int(30), "20 + 10");
}

#[test]
fn range_offsets_treat_null_keys_as_peer_only() {
    let chunk = two_columns(
        &[Value::Int(1), Value::Int(1), Value::Int(1)],
        &[Value::Int(10), Value::Null, Value::Int(30)],
    );
    let payload = window_spec_value(&[0], &[(1, true)], 7, (RANGE, PRECEDING, 15.0, CURRENT_ROW, 0.0), 1, 1);
    let rows = run(payload, chunk);
    // Ascending with NULLS LAST: 10, 30, NULL.
    assert_eq!(rows[0][2], Value::Int(10), "10 is alone: NULL is outside the value window");
    assert_eq!(rows[1][2], Value::Int(30), "30's window is [15, 30], NULL excluded");
    assert_eq!(rows[2][2], Value::Null, "NULL row: frame is its peer group, whose value is NULL");
}

#[test]
fn range_offsets_require_a_single_order_key() {
    let payload = window_spec_value(&[], &[(0, true), (1, true)], 7, (RANGE, PRECEDING, 1.0, CURRENT_ROW, 0.0), 0, 1);
    let mut runtime = FixedRuntime(vec![ints(&[1])]);
    let mut sink = Collect::default();
    let error = Vm::new()
        .execute_dag(&plan(payload), FragmentId(0), &mut runtime, &mut sink)
        .expect_err("two order keys");
    assert!(error.contains("exactly one ORDER BY column"), "{error}");
}

