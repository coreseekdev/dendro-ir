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

struct StaticRuntime {
    chunks: Vec<Chunk>,
}

impl Runtime for StaticRuntime {
    fn open_source(&mut self, _operator: &Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(VecSource {
            chunks: self.chunks.clone(),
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

fn aggregate_plan(mode: AggregateMode, payload: Vec<u32>) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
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

#[test]
fn partial_then_final_matches_complete() {
    let mut partial_plan = aggregate_plan(AggregateMode::Partial1, vec![]);
    let group_program = partial_plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Return,
    ]));
    let sum_program = partial_plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(1),
        ScalarStep::Return,
    ]));
    let aggregate_id = partial_plan.fragment(FragmentId(0)).operators[1].id;
    partial_plan
        .fragment_mut(FragmentId(0))
        .operator_mut(aggregate_id)
        .payload = vec![1, group_program, 2, 1, sum_program, 0, u32::MAX];

    let mut partial_output = CollectSink::default();
    Vm::new()
        .execute_dag(
            &partial_plan,
            FragmentId(0),
            &mut AggRuntime,
            &mut partial_output,
        )
        .unwrap();

    let mut final_plan = aggregate_plan(AggregateMode::Final, vec![]);
    let group_program = final_plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Return,
    ]));
    let sum_program = final_plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(1),
        ScalarStep::Return,
    ]));
    let aggregate_id = final_plan.fragment(FragmentId(0)).operators[1].id;
    final_plan
        .fragment_mut(FragmentId(0))
        .operator_mut(aggregate_id)
        .payload = vec![1, group_program, 2, 1, sum_program, 0, u32::MAX];

    let mut final_output = CollectSink::default();
    Vm::new()
        .execute_dag(
            &final_plan,
            FragmentId(0),
            &mut StaticRuntime {
                chunks: partial_output.chunks,
            },
            &mut final_output,
        )
        .unwrap();

    let rows: Vec<Vec<Value>> = final_output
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
