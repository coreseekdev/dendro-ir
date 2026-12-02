use dendro_ir::exec_plan::{
    AggregateKind, AggregateMode, ExecOp, ExecutionPlan, Fragment, FragmentId, Operator,
    OperatorId, PortRef, SinkKind, SourceKind,
};
use dendro_ir::scalar::{ScalarProgram, ScalarStep, Value};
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
    fn open_source(&mut self, _operator: &Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(Fixed {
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

#[derive(Default)]
struct Collect {
    chunks: Vec<Chunk>,
}

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        self.chunks.push(chunk);
        Ok(FlowControl::Continue)
    }
}

fn rows(sink: &Collect) -> Vec<Vec<Value>> {
    sink.chunks
        .iter()
        .flat_map(|chunk| (0..chunk.len()).map(move |index| chunk.row(index).unwrap()))
        .collect()
}

fn aggregate_plan(mode: AggregateMode, payload: Vec<u32>) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let aggregate = fragment.add_operator(ExecOp::Aggregate {
        kind: AggregateKind::Hash,
        mode,
    });
    fragment.operator_mut(aggregate).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(aggregate).payload = payload;
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(aggregate, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

fn key_program() -> ScalarProgram {
    ScalarProgram::new(vec![ScalarStep::Column(0), ScalarStep::Return])
}

#[test]
fn partial2_merges_partial_states() {
    let mut plan = aggregate_plan(AggregateMode::Partial2, vec![1, 0, 1, 1, u32::MAX]);
    plan.add_scalar_program(key_program());
    let input = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(2)],
        vec![Value::Int(5), Value::Int(7), Value::Int(3)],
    ])
    .unwrap();
    let mut runtime = FixedRuntime(vec![input]);
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(
        rows(&sink),
        vec![
            vec![Value::Int(1), Value::Int(12)],
            vec![Value::Int(2), Value::Int(3)],
        ]
    );
}

#[test]
fn dedup_keeps_one_row_per_key() {
    let mut plan = aggregate_plan(AggregateMode::Dedup, vec![1, 0, 0]);
    plan.add_scalar_program(key_program());
    let input = Chunk::new(vec![
        vec![Value::Int(7), Value::Int(7), Value::Int(9)],
        vec![
            Value::Text("a".to_string()),
            Value::Text("b".to_string()),
            Value::Text("c".to_string()),
        ],
    ])
    .unwrap();
    let mut runtime = FixedRuntime(vec![input]);
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(
        rows(&sink),
        vec![vec![Value::Int(7)], vec![Value::Int(9)]]
    );
}

#[test]
fn stream_aggregate_requires_sorted_input() {
    let mut plan = aggregate_plan(
        AggregateMode::Complete,
        vec![1, 0, 1, 0, u32::MAX],
    );
    plan.add_scalar_program(key_program());
    plan.fragment_mut(FragmentId(0)).operator_mut(OperatorId(1)).op = ExecOp::Aggregate {
        kind: AggregateKind::Stream,
        mode: AggregateMode::Complete,
    };
    let sorted = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(1), Value::Int(2)],
        vec![Value::Int(10), Value::Int(20), Value::Int(30)],
    ])
    .unwrap();
    let mut runtime = FixedRuntime(vec![sorted]);
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(
        rows(&sink),
        vec![
            vec![Value::Int(1), Value::Int(2)],
            vec![Value::Int(2), Value::Int(1)],
        ]
    );

    let unsorted = Chunk::new(vec![
        vec![Value::Int(2), Value::Int(1)],
        vec![Value::Int(1), Value::Int(2)],
    ])
    .unwrap();
    let mut runtime = FixedRuntime(vec![unsorted]);
    let mut sink = Collect::default();
    assert!(
        Vm::new()
            .execute_dag(&plan, FragmentId(0), &mut runtime, &mut sink)
            .is_err()
    );
}

#[test]
fn exchange_concatenates_its_inputs() {
    let mut fragment = Fragment::new(FragmentId(0));
    let left = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let right = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let exchange = fragment.add_operator(ExecOp::Exchange(
        dendro_ir::exec_plan::ExchangeKind::Gather,
    ));
    fragment.operator_mut(exchange).inputs = vec![
        PortRef::new(left, 0),
        PortRef::new(right, 0),
    ];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(exchange, 0)];
    fragment.sources.push(left);
    fragment.sources.push(right);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);

    let input = Chunk::new(vec![vec![Value::Int(1), Value::Int(2)]]).unwrap();
    let mut runtime = FixedRuntime(vec![input]);
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(rows(&sink).len(), 4);
}
#[test]
fn sort_orders_by_required_keys() {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let sort = fragment.add_operator(ExecOp::Sort);
    fragment.operator_mut(sort).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(sort).properties = Some(
        dendro_ir::memo::PhysicalProperties::ordered(vec![dendro_ir::memo::SortKey {
            column: 0,
            descending: true,
            nulls_first: false,
        }]),
    );
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(sort, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);

    let input = Chunk::new(vec![vec![Value::Int(3), Value::Int(1), Value::Int(2)]]).unwrap();
    let mut runtime = FixedRuntime(vec![input]);
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(
        rows(&sink),
        vec![
            vec![Value::Int(3)],
            vec![Value::Int(2)],
            vec![Value::Int(1)],
        ]
    );
}

