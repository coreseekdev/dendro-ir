//! The Arrow hash exchange must partition rows exactly like the reference VM,
//! including the bucket each key lands in.

use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::exec_plan::{
    ExchangeKind, ExecOp, ExecutionPlan, Fragment, FragmentId, Operator, PortRef, SinkKind,
    SourceKind,
};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{
    ArrowChunkSource, ArrowRuntime, ArrowSink, ArrowVm, Chunk, ChunkSource, FlowControl, Runtime,
    Sink, Vm, VmError,
};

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

struct ValueRows {
    left: Vec<Chunk>,
    right: Vec<Chunk>,
}

impl Runtime for ValueRows {
    fn open_source(&mut self, operator: &Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        let chunks = if operator.id.0 == 0 {
            self.left.clone()
        } else {
            self.right.clone()
        };
        Ok(Box::new(Fixed { chunks, next: 0 }))
    }

    fn filter(&mut self, _operator: &Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
}

struct FixedArrow {
    chunks: Vec<ArrowChunk>,
    next: usize,
}

impl ArrowChunkSource for FixedArrow {
    fn next(&mut self) -> Result<Option<ArrowChunk>, VmError> {
        let chunk = self.chunks.get(self.next).cloned();
        self.next += 1;
        Ok(chunk)
    }
}

struct ArrowRows {
    left: Vec<ArrowChunk>,
    right: Vec<ArrowChunk>,
}

impl ArrowRuntime for ArrowRows {
    fn open_source(&mut self, operator: &Operator) -> Result<Box<dyn ArrowChunkSource>, VmError> {
        let chunks = if operator.id.0 == 0 {
            self.left.clone()
        } else {
            self.right.clone()
        };
        Ok(Box::new(FixedArrow { chunks, next: 0 }))
    }

    fn filter(&mut self, _operator: &Operator, chunk: ArrowChunk) -> Result<ArrowChunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &Operator, chunk: ArrowChunk) -> Result<ArrowChunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Collect(Vec<Vec<String>>);

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        self.0.push(
            (0..chunk.len())
                .map(|row| format!("{:?}", chunk.row(row).unwrap()))
                .collect(),
        );
        Ok(FlowControl::Continue)
    }
}

#[derive(Default)]
struct ArrowCollect(Vec<Vec<String>>);

impl ArrowSink for ArrowCollect {
    fn push(&mut self, chunk: ArrowChunk) -> Result<FlowControl, VmError> {
        let values = chunk.to_value_chunk()?;
        self.0.push(
            (0..values.len())
                .map(|row| format!("{:?}", values.row(row).unwrap()))
                .collect(),
        );
        Ok(FlowControl::Continue)
    }
}

fn make_plan(payload: Vec<u32>) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let first = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let second = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let exchange = fragment.add_operator(ExecOp::Exchange(ExchangeKind::Hash));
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

fn chunk(values: &[Value]) -> Chunk {
    Chunk::new(vec![values.to_vec()]).unwrap()
}

/// Run the same exchange through both VMs and return their bucket contents.
fn run_both(payload: Vec<u32>, left: &[Value], right: &[Value]) -> (Vec<Vec<String>>, Vec<Vec<String>>) {
    let plan = make_plan(payload);

    let mut value_runtime = ValueRows {
        left: vec![chunk(left)],
        right: vec![chunk(right)],
    };
    let mut collect = Collect::default();
    Vm::new()
        .execute_dag(&plan, FragmentId(0), &mut value_runtime, &mut collect)
        .expect("value vm");

    let arrow_left = ArrowChunk::from_value_chunk(&chunk(left)).unwrap();
    let arrow_right = ArrowChunk::from_value_chunk(&chunk(right)).unwrap();
    let mut arrow_runtime = ArrowRows {
        left: vec![arrow_left],
        right: vec![arrow_right],
    };
    let mut arrow_collect = ArrowCollect::default();
    ArrowVm::new()
        .execute_dag(&plan, FragmentId(0), &mut arrow_runtime, &mut arrow_collect)
        .expect("arrow vm");

    (collect.0, arrow_collect.0)
}

#[test]
fn arrow_hash_exchange_matches_the_value_vm() {
    let left = [1, 2, 3, 4, 5, -7];
    let right = [7, 8, 9, 10, 11, -7];
    for buckets in 1..=4u32 {
        let (value, arrow) = run_both(
            vec![buckets, 0],
            &left.iter().map(|v| Value::Int(*v)).collect::<Vec<_>>(),
            &right.iter().map(|v| Value::Int(*v)).collect::<Vec<_>>(),
        );
        assert_eq!(value, arrow, "buckets={buckets}");
        let rows: usize = arrow.iter().map(Vec::len).sum();
        assert_eq!(rows, left.len() + right.len());
    }
}

#[test]
fn equal_keys_land_in_one_bucket() {
    let values = [Value::Int(7), Value::Int(7), Value::Int(7)];
    let (value, arrow) = run_both(vec![3, 0], &values, &values[..1]);
    assert_eq!(value, arrow);
    assert_eq!(arrow.len(), 1, "one key -> one bucket");
    assert_eq!(arrow[0].len(), 4);
}

#[test]
fn text_keys_hash_like_the_value_vm() {
    let left = [Value::Text("a".into()), Value::Text("bc".into())];
    let right = [Value::Text("a".into()), Value::Text("de".into())];
    for buckets in 1..=3u32 {
        let (value, arrow) = run_both(vec![buckets, 0], &left, &right);
        assert_eq!(value, arrow, "buckets={buckets}");
    }
}

#[test]
fn exchange_without_buckets_is_a_passthrough() {
    let (value, arrow) = run_both(vec![], &[Value::Int(1)], &[Value::Int(2)]);
    assert_eq!(value, arrow);
    let rows: usize = arrow.iter().map(Vec::len).sum();
    assert_eq!(rows, 2);
}
