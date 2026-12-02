use dendro_ir::exec_plan::{
    AggregateKind, AggregateMode, ExecOp, ExecutionPlan, Fragment, FragmentId, Operator, PortRef,
    SinkKind, SourceKind,
};
use dendro_ir::scalar::{ScalarProgram, ScalarStep, Value};
use dendro_ir::vm::{Chunk, ChunkSource, FlowControl, Runtime, Sink, Vm, VmError};

struct VecSource {
    chunks: Vec<Chunk>,
    index: usize,
}

impl ChunkSource for VecSource {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        let chunk = self.chunks.get(self.index).cloned();
        self.index += 1;
        Ok(chunk)
    }
}

struct AggRuntime;

impl Runtime for AggRuntime {
    fn open_source(&mut self, _operator: &Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(VecSource {
            chunks: vec![Chunk::new(vec![
                vec![
                    Value::Text("a".to_string()),
                    Value::Text("a".to_string()),
                    Value::Text("b".to_string()),
                ],
                vec![Value::Int(10), Value::Int(20), Value::Int(5)],
            ])?],
            index: 0,
        }))
    }

    fn filter(&mut self, _operator: &Operator, _chunk: Chunk) -> Result<Chunk, VmError> {
        Err("filter not used".to_string())
    }

    fn project(&mut self, _operator: &Operator, _chunk: Chunk) -> Result<Chunk, VmError> {
        Err("project not used".to_string())
    }
}

#[derive(Default)]
struct CollectSink {
    chunks: Vec<Chunk>,
}

impl Sink for CollectSink {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        self.chunks.push(chunk);
        Ok(FlowControl::Continue)
    }
}

#[test]
fn builtin_hash_aggregate_groups_and_accumulates() {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let aggregate = fragment.add_operator(ExecOp::Aggregate {
        kind: AggregateKind::Hash,
        mode: AggregateMode::Complete,
    });
    fragment.operator_mut(aggregate).inputs = vec![PortRef::new(source, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(aggregate, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);

    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    let group = plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Return,
    ]));
    let sum = plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(1),
        ScalarStep::Return,
    ]));
    plan.fragment_mut(FragmentId(0))
        .operator_mut(aggregate)
        .payload = vec![1, group, 2, 1, sum, 0, u32::MAX];

    let mut runtime = AggRuntime;
    let mut output = CollectSink::default();
    let stats = Vm::new()
        .execute_dag(&plan, FragmentId(0), &mut runtime, &mut output)
        .unwrap();
    assert_eq!(stats.rows, 2);
    let rows: Vec<Vec<Value>> = output
        .chunks
        .iter()
        .flat_map(|chunk| (0..chunk.len()).map(|index| chunk.row(index).unwrap()))
        .collect();
    assert_eq!(
        rows,
        vec![
            vec![Value::Text("a".to_string()), Value::Int(30), Value::Int(2)],
            vec![Value::Text("b".to_string()), Value::Int(5), Value::Int(1)],
        ]
    );
}
