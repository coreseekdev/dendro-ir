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
