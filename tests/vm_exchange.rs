use dendro_ir::exec_plan::{
    ExchangeKind, ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind,
};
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

struct Rows {
    left: Vec<Chunk>,
    right: Vec<Chunk>,
}

impl Runtime for Rows {
    fn open_source(&mut self, operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        let chunks = if operator.id.0 == 0 {
            self.left.clone()
        } else {
            self.right.clone()
        };
        Ok(Box::new(Fixed { chunks, next: 0 }))
    }

    fn filter(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Collect(Vec<Vec<i64>>);

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        let mut column = Vec::new();
        for index in 0..chunk.len() {
            column.push(chunk.row(index).unwrap()[0].as_i64().unwrap());
        }
        self.0.push(column);
        Ok(FlowControl::Continue)
    }
}

fn make_plan(kind: ExchangeKind, payload: Vec<u32>) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let first = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let second = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let exchange = fragment.add_operator(ExecOp::Exchange(kind));
    fragment.operator_mut(exchange).inputs = vec![PortRef::new(first, 0), PortRef::new(second, 0)];
    fragment.operator_mut(exchange).payload = payload;
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(exchange, 0)];
    fragment.sources.push(first);
    fragment.sources.push(second);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

fn chunk(values: Vec<i64>) -> Chunk {
    Chunk::new(vec![values.into_iter().map(Value::Int).collect()]).unwrap()
}

fn run(plan: &ExecutionPlan, left: Vec<i64>, right: Vec<i64>) -> Vec<Vec<i64>> {
    let mut runtime = Rows {
        left: vec![chunk(left)],
        right: vec![chunk(right)],
    };
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(plan, FragmentId(0), &mut runtime, &mut sink)
        .expect("vm");
    sink.0
}

#[test]
fn hash_exchange_partitions_rows_into_buckets() {
    let plan = make_plan(ExchangeKind::Hash, vec![2, 0]);
    let buckets = run(&plan, vec![1, 2, 3], vec![4, 5, 6]);
    let total: usize = buckets.iter().map(Vec::len).sum();
    assert_eq!(total, 6, "every row lands in exactly one bucket");

    // A key must always land in the same bucket.
    let plan = make_plan(ExchangeKind::Hash, vec![3, 0]);
    let buckets = run(&plan, vec![7, 7], vec![7]);
    assert_eq!(buckets.len(), 1, "one key -> one bucket");
    assert_eq!(buckets[0].len(), 3);
}

#[test]
fn exchange_without_buckets_is_a_passthrough() {
    let plan = make_plan(ExchangeKind::Hash, Vec::new());
    let chunks = run(&plan, vec![1, 2], vec![3]);
    let total: usize = chunks.iter().map(Vec::len).sum();
    assert_eq!(total, 3);
}

#[test]
fn gather_concatenates_inputs() {
    let plan = make_plan(ExchangeKind::Gather, Vec::new());
    let chunks = run(&plan, vec![1, 2], vec![3]);
    let total: usize = chunks.iter().map(Vec::len).sum();
    assert_eq!(total, 3);
}
