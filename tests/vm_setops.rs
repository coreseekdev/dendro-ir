use dendro_ir::exec_plan::{
    ExecOp, ExecutionPlan, Fragment, FragmentId, JoinKind, PortRef, SetOpKind, SinkKind, SourceKind,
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

struct TwoSources {
    left: Vec<Chunk>,
    right: Vec<Chunk>,
}

impl Runtime for TwoSources {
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
struct Collect(Vec<i64>);

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        for index in 0..chunk.len() {
            if let Some(value) = chunk.row(index).unwrap()[0].as_i64() {
                self.0.push(value);
            }
        }
        Ok(FlowControl::Continue)
    }
}

fn chunk(values: Vec<i64>) -> Chunk {
    Chunk::new(vec![values.into_iter().map(Value::Int).collect()]).unwrap()
}

fn plan(op: ExecOp, payload: Vec<u32>) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let left = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let right = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let apply = fragment.add_operator(op);
    fragment.operator_mut(apply).payload = payload;
    fragment.operator_mut(apply).inputs = vec![PortRef::new(left, 0), PortRef::new(right, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(apply, 0)];
    fragment.sources.push(left);
    fragment.sources.push(right);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

fn run(plan: &ExecutionPlan, left: Vec<i64>, right: Vec<i64>) -> Vec<i64> {
    let mut runtime = TwoSources {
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
fn semi_join_keeps_matching_left_rows() {
    let plan = plan(
        ExecOp::SemiJoin {
            kind: JoinKind::Hash,
            anti: false,
        },
        vec![0, 0, 0, 0],
    );
    assert_eq!(run(&plan, vec![1, 2], vec![2, 3]), vec![2]);
}

#[test]
fn anti_join_keeps_non_matching_left_rows() {
    let plan = plan(
        ExecOp::SemiJoin {
            kind: JoinKind::Hash,
            anti: true,
        },
        vec![0, 1, 0, 0],
    );
    assert_eq!(run(&plan, vec![1, 2], vec![2, 3]), vec![1]);
}

#[test]
fn union_all_and_distinct() {
    let all = plan(
        ExecOp::SetOp {
            kind: SetOpKind::Union,
            all: true,
        },
        vec![1],
    );
    assert_eq!(run(&all, vec![1, 2], vec![2, 3]), vec![1, 2, 2, 3]);

    let distinct = plan(
        ExecOp::SetOp {
            kind: SetOpKind::Union,
            all: false,
        },
        vec![0],
    );
    assert_eq!(run(&distinct, vec![1, 2], vec![2, 3]), vec![1, 2, 3]);
}

#[test]
fn except_and_intersect() {
    let except = plan(
        ExecOp::SetOp {
            kind: SetOpKind::Except,
            all: false,
        },
        vec![0],
    );
    assert_eq!(run(&except, vec![1, 2, 3], vec![2]), vec![1, 3]);

    let intersect = plan(
        ExecOp::SetOp {
            kind: SetOpKind::Intersect,
            all: false,
        },
        vec![0],
    );
    assert_eq!(run(&intersect, vec![1, 2, 3], vec![2, 3, 4]), vec![2, 3]);
}

#[test]
fn distinct_drops_duplicates() {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let distinct = fragment.add_operator(ExecOp::Distinct);
    fragment.operator_mut(distinct).inputs = vec![PortRef::new(source, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(distinct, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);

    let mut runtime = TwoSources {
        left: vec![chunk(vec![1, 1, 2])],
        right: Vec::new(),
    };
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan, FragmentId(0), &mut runtime, &mut sink)
        .expect("vm");
    assert_eq!(sink.0, vec![1, 2]);
}

#[test]
fn new_ops_survive_bitcode_roundtrip() {
    let plan = plan(
        ExecOp::SetOp {
            kind: SetOpKind::Intersect,
            all: true,
        },
        vec![1],
    );
    let program = plan.to_bitcode().expect("bitcode");
    let bytes = dendro_ir::bitcode::encode(&program).expect("encode");
    let decoded = dendro_ir::bitcode::decode(&bytes).expect("decode");
    let restored = ExecutionPlan::from_bitcode(&decoded).expect("plan");
    // INTERSECT ALL keeps min(count_left, count_right) copies.
    assert_eq!(run(&restored, vec![1, 2, 2], vec![2]), vec![2]);
}
