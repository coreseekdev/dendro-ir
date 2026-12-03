//! H12: EXPLAIN ANALYZE profiles are built from a real VM run.

use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::observe::ExecutionProfile;
use dendro_ir::telemetry::{Metrics, Trace};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{Chunk, ChunkSource, FlowControl, Runtime, Sink, Vm, VmError};

struct One(Vec<Chunk>);

impl ChunkSource for One {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        Ok(if self.0.is_empty() {
            None
        } else {
            Some(self.0.remove(0))
        })
    }
}

struct Passthrough(Vec<Chunk>);

impl Runtime for Passthrough {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(One(self.0.clone())))
    }
    fn filter(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
    fn project(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Count(usize);

impl Sink for Count {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        self.0 += chunk.len();
        Ok(FlowControl::Continue)
    }
}

fn plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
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
    plan.with_trace_id("trace-42")
}

#[test]
fn profile_reflects_real_per_operator_execution() {
    let plan = plan();
    assert_eq!(plan.trace_id.as_deref(), Some("trace-42"));
    let chunk = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(2), Value::Int(3)],
        vec![Value::Int(4), Value::Int(5), Value::Int(6)],
    ])
    .unwrap();
    let mut runtime = Passthrough(vec![chunk]);
    let mut sink = Count::default();
    let stats = Vm::new()
        .execute(&plan, FragmentId(0), &mut runtime, &mut sink)
        .expect("vm run");

    assert_eq!(stats.rows, 3);
    assert_eq!(
        stats.operator_elapsed_us.len(),
        2,
        "filter and project are timed"
    );

    let mut profile = ExecutionProfile::from_vm_stats(&stats);
    profile.trace_id = plan.trace_id.clone();
    profile.plan_hash = plan.plan_key("catalog-v1", "main").ok().map(|key| key.hash);
    assert_eq!(profile.operators.len(), 2);
    assert_eq!(
        profile.total_elapsed_us(),
        stats.operator_elapsed_us.iter().map(|(_, us)| us).sum::<u64>()
    );
    let mut metrics = Metrics::default();
    let mut trace = Trace::default();
    profile.export(&mut metrics, &mut trace);
    assert_eq!(metrics.latest("elapsed_us"), Some(profile.total_elapsed_us() as f64));
    assert_eq!(metrics.counter_sum("rows"), stats.rows as f64);
    assert_eq!(trace.children(0).count(), profile.operators.len());

    let rendered = profile.render();
    assert!(rendered.contains("trace trace-42"), "{rendered}");
    assert!(rendered.contains("plan "), "{rendered}");
    assert_eq!(rendered.lines().filter(|line| line.contains("operator")).count(), 2);
}
