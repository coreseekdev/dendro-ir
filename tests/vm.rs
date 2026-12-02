use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::exec_plan::{
    ExecOp, ExecutionPlan, Fragment, FragmentId, Operator, PortRef, SinkKind, SourceKind,
};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{ArrowSink, Chunk, ChunkSource, FlowControl, Runtime, Sink, Vm, VmError};

struct TestSource {
    chunks: Vec<Chunk>,
    index: usize,
}

impl ChunkSource for TestSource {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        let chunk = self.chunks.get(self.index).cloned();
        self.index += 1;
        Ok(chunk)
    }
}

struct TestRuntime;

impl Runtime for TestRuntime {
    fn open_source(&mut self, _operator: &Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(TestSource {
            chunks: vec![
                Chunk::new(vec![
                    vec![Value::Int(1), Value::Int(2), Value::Int(3)],
                    vec![
                        Value::Text("a".to_string()),
                        Value::Text("b".to_string()),
                        Value::Text("c".to_string()),
                    ],
                ])?,
                Chunk::new(vec![
                    vec![Value::Int(4), Value::Int(5)],
                    vec![Value::Text("d".to_string()), Value::Text("e".to_string())],
                ])?,
            ],
            index: 0,
        }))
    }

    fn filter(&mut self, _operator: &Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        let column = chunk
            .column(0)
            .ok_or_else(|| "missing filter column".to_string())?;
        let keep: Vec<bool> = column
            .iter()
            .map(|value| value.as_i64().is_some_and(|value| value >= 2))
            .collect();
        chunk.filter_rows(&keep)
    }

    fn project(&mut self, _operator: &Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        chunk.project(&[1, 0])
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

fn plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let filter = fragment.add_operator(ExecOp::Filter);
    fragment.operator_mut(filter).inputs = vec![PortRef::new(source, 0)];
    let project = fragment.add_operator(ExecOp::Project);
    fragment.operator_mut(project).inputs = vec![PortRef::new(filter, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(project, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);

    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn vm_executes_source_filter_project_sink() {
    let plan = plan();
    let mut runtime = TestRuntime;
    let mut sink = CollectSink::default();
    let stats = Vm::new()
        .execute(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(stats.batches, 2);
    assert_eq!(stats.rows, 4);
    let rows: Vec<Vec<Value>> = sink
        .chunks
        .iter()
        .flat_map(|chunk| (0..chunk.len()).map(|index| chunk.row(index).unwrap()))
        .collect();
    assert_eq!(
        rows,
        vec![
            vec![Value::Text("b".to_string()), Value::Int(2)],
            vec![Value::Text("c".to_string()), Value::Int(3)],
            vec![Value::Text("d".to_string()), Value::Int(4)],
            vec![Value::Text("e".to_string()), Value::Int(5)],
        ]
    );
}

#[test]
fn vm_executes_from_bitcode() {
    let plan = plan();
    let program = plan.to_bitcode().unwrap();
    let bytes = dendro_ir::bitcode::encode(&program).unwrap();
    let decoded = dendro_ir::bitcode::decode(&bytes).unwrap();
    let mut runtime = TestRuntime;
    let mut sink = CollectSink::default();
    let stats = Vm::new()
        .execute_bitcode(&decoded, &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(stats.rows, 4);
}

#[test]
fn vm_rejects_non_linear_inputs() {
    let mut fragment = Fragment::new(FragmentId(0));
    let left = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let right = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let filter = fragment.add_operator(ExecOp::Filter);
    fragment.operator_mut(filter).inputs = vec![PortRef::new(left, 0), PortRef::new(right, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(filter, 0)];
    fragment.sources.push(left);
    fragment.sources.push(right);
    fragment.sinks.push(sink);

    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    assert!(plan.validate().is_ok());
    let mut runtime = TestRuntime;
    let mut sink = CollectSink::default();
    assert!(Vm::new()
        .execute(&plan, FragmentId(0), &mut runtime, &mut sink)
        .is_err());
}

struct ScalarRuntime;

impl Runtime for ScalarRuntime {
    fn open_source(&mut self, _operator: &Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        TestRuntime.open_source(_operator)
    }

    fn filter(&mut self, _operator: &Operator, _chunk: Chunk) -> Result<Chunk, VmError> {
        Err("scalar filter should not call runtime".to_string())
    }

    fn project(&mut self, _operator: &Operator, _chunk: Chunk) -> Result<Chunk, VmError> {
        Err("scalar project should not call runtime".to_string())
    }
}

#[test]
fn vm_uses_scalar_programs_when_present() {
    use dendro_ir::scalar::{CompareOp, ScalarProgram, ScalarStep, Value};

    let mut plan = plan();
    let filter_program = plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Const(Value::Int(2)),
        ScalarStep::Compare(CompareOp::Ge),
        ScalarStep::Return,
    ]));
    let first_projection = plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(1),
        ScalarStep::Return,
    ]));
    let second_projection = plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Return,
    ]));
    let fragment = plan.fragment_mut(FragmentId(0));
    fragment.operators[1].scalars = vec![filter_program];
    fragment.operators[2].scalars = vec![first_projection, second_projection];

    let mut runtime = ScalarRuntime;
    let mut sink = CollectSink::default();
    let stats = Vm::new()
        .execute(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(stats.rows, 4);
    let rows: Vec<Vec<Value>> = sink
        .chunks
        .iter()
        .flat_map(|chunk| (0..chunk.len()).map(|index| chunk.row(index).unwrap()))
        .collect();
    assert_eq!(
        rows,
        vec![
            vec![Value::Text("b".to_string()), Value::Int(2)],
            vec![Value::Text("c".to_string()), Value::Int(3)],
            vec![Value::Text("d".to_string()), Value::Int(4)],
            vec![Value::Text("e".to_string()), Value::Int(5)],
        ]
    );
}

#[test]
fn vm_applies_policy_filter() {
    use dendro_ir::policy::{PolicyCommand, PolicySpec};
    use dendro_ir::scalar::{CompareOp, ScalarProgram, ScalarStep, Value};

    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let policy = fragment.add_operator(ExecOp::PolicyFilter(0));
    fragment.operator_mut(policy).inputs = vec![PortRef::new(source, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(policy, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);

    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    let scalar = plan.add_scalar_program(ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Const(Value::Int(2)),
        ScalarStep::Compare(CompareOp::Ge),
        ScalarStep::Return,
    ]));
    plan.add_policy(
        PolicySpec::new(0, "orders", PolicyCommand::Select)
            .with_catalog_version("catalog-1")
            .with_using(scalar),
    );
    plan.fragment_mut(FragmentId(0))
        .operator_mut(policy)
        .scalars = vec![scalar];

    let mut runtime = ScalarRuntime;
    let mut sink = CollectSink::default();
    let stats = Vm::new()
        .execute(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(stats.rows, 4);
    assert_eq!(sink.chunks.iter().map(Chunk::len).sum::<usize>(), 4);
}

#[derive(Default)]
struct CollectArrowSink {
    chunks: Vec<ArrowChunk>,
}

impl ArrowSink for CollectArrowSink {
    fn push(&mut self, chunk: ArrowChunk) -> Result<FlowControl, VmError> {
        self.chunks.push(chunk);
        Ok(FlowControl::Continue)
    }
}

#[test]
fn vm_executes_to_arrow_sink() {
    let plan = plan();
    let mut runtime = TestRuntime;
    let mut sink = CollectArrowSink::default();
    let stats = Vm::new()
        .execute_to_arrow(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(stats.rows, 4);
    let rows: Vec<Vec<Value>> = sink
        .chunks
        .iter()
        .flat_map(|chunk| {
            let values = chunk.to_value_chunk().unwrap();
            (0..values.len())
                .map(move |index| values.row(index).unwrap())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(rows.len(), 4);
}
