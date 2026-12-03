//! The columnar window path must produce the same rows and ranks as the
//! reference VM for row_number, rank and dense_rank.

use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::exec_plan::{
    ExecOp, ExecutionPlan, Fragment, FragmentId, Operator, PortRef, SinkKind, SourceKind,
};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{
    ArrowChunkSource, ArrowRuntime, ArrowSink, ArrowVm, Chunk, ChunkSource, FlowControl, Runtime,
    Sink, Vm, VmError,
};

struct FixedChunks {
    chunks: Vec<Chunk>,
    next: usize,
}

impl ChunkSource for FixedChunks {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        let chunk = self.chunks.get(self.next).cloned();
        self.next += 1;
        Ok(chunk)
    }
}

struct ValueRuntime(Vec<Chunk>);

impl Runtime for ValueRuntime {
    fn open_source(&mut self, _operator: &Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(FixedChunks {
            chunks: self.0.clone(),
            next: 0,
        }))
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

struct ArrowSource(Vec<ArrowChunk>);

impl ArrowRuntime for ArrowSource {
    fn open_source(&mut self, _operator: &Operator) -> Result<Box<dyn ArrowChunkSource>, VmError> {
        Ok(Box::new(FixedArrow {
            chunks: self.0.clone(),
            next: 0,
        }))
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
        self.0.push(rows(&chunk));
        Ok(FlowControl::Continue)
    }
}

#[derive(Default)]
struct ArrowCollect(Vec<Vec<String>>);

impl ArrowSink for ArrowCollect {
    fn push(&mut self, chunk: ArrowChunk) -> Result<FlowControl, VmError> {
        self.0.push(rows(&chunk.to_value_chunk()?));
        Ok(FlowControl::Continue)
    }
}

fn rows(chunk: &Chunk) -> Vec<String> {
    (0..chunk.len())
        .map(|row| format!("{:?}", chunk.row(row).unwrap()))
        .collect()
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

fn chunk(columns: Vec<Vec<Value>>) -> Chunk {
    Chunk::new(columns).unwrap()
}

fn run_value(payload: Vec<u32>, chunks: Vec<Chunk>) -> Vec<String> {
    let mut runtime = ValueRuntime(chunks);
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan(payload), FragmentId(0), &mut runtime, &mut sink)
        .expect("value vm");
    sink.0.into_iter().flatten().collect()
}

fn run_arrow(payload: Vec<u32>, chunks: Vec<Chunk>) -> Vec<String> {
    let chunks: Vec<ArrowChunk> = chunks
        .iter()
        .map(|chunk| ArrowChunk::from_value_chunk(chunk).unwrap())
        .collect();
    let mut runtime = ArrowSource(chunks);
    let mut sink = ArrowCollect::default();
    ArrowVm::new()
        .execute_dag(&plan(payload), FragmentId(0), &mut runtime, &mut sink)
        .expect("arrow vm");
    sink.0.into_iter().flatten().collect()
}

fn assert_parity(payload: Vec<u32>, chunks: Vec<Chunk>) {
    let value = run_value(payload.clone(), chunks.clone());
    let arrow = run_arrow(payload, chunks);
    assert_eq!(value, arrow);
}

fn partitioned() -> Chunk {
    chunk(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(2), Value::Int(2)],
        vec![Value::Int(10), Value::Int(20), Value::Int(30), Value::Int(40)],
    ])
}

#[test]
fn row_number_parity() {
    assert_parity(vec![1, 0, 1, 1, 1, 0], vec![partitioned()]);
}

#[test]
fn rank_and_dense_rank_parity() {
    let peers = chunk(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(1)],
        vec![Value::Int(10), Value::Int(10), Value::Int(20)],
    ]);
    assert_parity(vec![1, 0, 1, 1, 1, 1], vec![peers.clone()]);
    assert_parity(vec![1, 0, 1, 1, 1, 2], vec![peers]);
}

#[test]
fn null_ordering_parity() {
    let with_null = chunk(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(1)],
        vec![Value::Int(1), Value::Null, Value::Int(2)],
    ]);
    assert_parity(vec![1, 0, 1, 1, 1, 0], vec![with_null.clone()]);
    assert_parity(vec![1, 0, 1, 1, 0, 0], vec![with_null]);
}

#[test]
fn null_partition_keys_group_together() {
    let nulls = chunk(vec![
        vec![Value::Null, Value::Null, Value::Int(1)],
        vec![Value::Int(5), Value::Int(6), Value::Int(7)],
    ]);
    assert_parity(vec![1, 0, 1, 1, 1, 0], vec![nulls]);
}

#[test]
fn multiple_input_chunks_rank_globally() {
    let first = chunk(vec![
        vec![Value::Int(1), Value::Int(1)],
        vec![Value::Int(20), Value::Int(10)],
    ]);
    let second = chunk(vec![
        vec![Value::Int(1), Value::Int(2)],
        vec![Value::Int(30), Value::Int(5)],
    ]);
    assert_parity(vec![1, 0, 1, 1, 1, 0], vec![first, second]);
}

#[test]
fn text_order_keys_parity() {
    let text = chunk(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(1)],
        vec![
            Value::Text("b".into()),
            Value::Text("a".into()),
            Value::Text("c".into()),
        ],
    ]);
    assert_parity(vec![1, 0, 1, 1, 1, 0], vec![text]);
}

#[test]
fn floating_peers_use_bits_like_the_value_vm() {
    let floats = chunk(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(1)],
        vec![Value::Float(1.5), Value::Float(1.5), Value::Float(2.5)],
    ]);
    assert_parity(vec![1, 0, 1, 1, 1, 1], vec![floats]);
}

#[test]
fn empty_input_produces_no_rows() {
    let empty = chunk(vec![vec![]]);
    assert_eq!(run_value(vec![1, 0, 1, 1, 1, 0], vec![empty.clone()]).len(), 0);
    assert_eq!(run_arrow(vec![1, 0, 1, 1, 1, 0], vec![empty]).len(), 0);
}

const NO_ARG: u32 = u32::MAX;

fn framed(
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

#[test]
fn framed_aggregate_parity() {
    let values = chunk(vec![
        vec![Value::Int(1); 5],
        vec![
            Value::Float(10.0),
            Value::Float(10.0),
            Value::Float(20.0),
            Value::Float(30.0),
            Value::Float(40.0),
        ],
    ]);
    let payloads = [
        // sum, ROWS 1 PRECEDING .. CURRENT ROW
        framed(&[0], &[(1, true)], 7, (1, 1, 1, 2, 0), 1, 1),
        // avg, RANGE UNBOUNDED PRECEDING .. CURRENT ROW
        framed(&[0], &[(1, true)], 8, (2, 0, 0, 2, 0), 1, 1),
        // min / max over GROUPS 1 PRECEDING .. 1 FOLLOWING
        framed(&[0], &[(1, true)], 9, (3, 1, 1, 3, 1), 1, 1),
        framed(&[0], &[(1, true)], 10, (3, 1, 1, 3, 1), 1, 1),
        // count(*) over the whole partition
        framed(&[0], &[(1, true)], 6, (2, 0, 0, 4, 0), NO_ARG, 1),
        // sum, ROWS BETWEEN CURRENT ROW AND 1 FOLLOWING
        framed(&[0], &[(1, true)], 7, (1, 2, 0, 3, 1), 1, 1),
    ];
    for payload in payloads {
        assert_parity(payload, vec![values.clone()]);
    }
}

#[test]
fn frame_exclusion_parity() {
    let values = chunk(vec![
        vec![Value::Int(1); 4],
        vec![
            Value::Int(10),
            Value::Int(10),
            Value::Int(20),
            Value::Int(30),
        ],
    ]);
    for exclude in 0..=3u32 {
        let mut payload = framed(&[0], &[(1, true)], 7, (1, 0, 0, 4, 0), 1, 1);
        payload.push(exclude);
        assert_parity(payload, vec![values.clone()]);
    }
}

#[test]
fn ntile_lag_lead_parity() {
    let values = chunk(vec![
        vec![Value::Int(1); 5],
        vec![
            Value::Int(10),
            Value::Int(20),
            Value::Int(30),
            Value::Int(40),
            Value::Int(50),
        ],
    ]);
    let payloads = [
        framed(&[0], &[(1, true)], 3, (2, 0, 0, 2, 0), NO_ARG, 2),
        framed(&[0], &[(1, true)], 3, (2, 0, 0, 2, 0), NO_ARG, 5),
        framed(&[0], &[(1, true)], 4, (2, 0, 0, 2, 0), 1, 1),
        framed(&[0], &[(1, true)], 5, (2, 0, 0, 2, 0), 1, 2),
    ];
    for payload in payloads {
        assert_parity(payload, vec![values.clone()]);
    }
}


fn framed_value(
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
fn range_offset_parity() {
    let values = chunk(vec![
        vec![Value::Int(1); 4],
        vec![
            Value::Int(10),
            Value::Int(20),
            Value::Int(30),
            Value::Int(40),
        ],
    ]);
    let payloads = [
        framed_value(&[0], &[(1, true)], 7, (2, 1, 15.0, 2, 0.0), 1, 1),
        framed_value(&[0], &[(1, false)], 7, (2, 1, 15.0, 2, 0.0), 1, 1),
        framed_value(&[0], &[(1, true)], 7, (2, 2, 0.0, 3, 15.0), 1, 1),
    ];
    for payload in payloads {
        assert_parity(payload, vec![values.clone()]);
    }
}

#[test]
fn linear_arrow_vm_runs_a_window() {
    let values = chunk(vec![
        vec![Value::Int(1); 3],
        vec![Value::Int(30), Value::Int(10), Value::Int(20)],
    ]);
    let payload = framed(&[0], &[(1, true)], 7, (2, 0, 0, 2, 0), 1, 1);
    let expected = run_value(payload.clone(), vec![values.clone()]);
    let arrow = ArrowChunk::from_value_chunk(&values).unwrap();
    let mut runtime = ArrowSource(vec![arrow]);
    let mut sink = ArrowCollect::default();
    ArrowVm::new()
        .execute(&plan(payload), FragmentId(0), &mut runtime, &mut sink)
        .expect("linear window");
    let actual: Vec<String> = sink.0.into_iter().flatten().collect();
    assert_eq!(expected, actual);
}

