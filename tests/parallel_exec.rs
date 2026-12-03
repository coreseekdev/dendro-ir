//! H11: fragment replicas execute concurrently over row morsels and produce
//! the same rows as the sequential runner.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::exec_plan::{
    ExchangeKind, ExchangeSpec, ExecOp, ExecutionPlan, Fragment, FragmentId, OperatorId, PortRef,
    SinkKind, SourceKind,
};
use dendro_ir::flow::FlowRunner;
use dendro_ir::parallel::FragmentDegree;
use dendro_ir::scalar::Value;
use dendro_ir::schedule::Schedule;
use dendro_ir::vm::Chunk;

fn plan() -> ExecutionPlan {
    let mut source_fragment = Fragment::new(FragmentId(0));
    let source = source_fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let sink = source_fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    source_fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
    source_fragment.sources.push(source);
    source_fragment.sinks.push(sink);
    source_fragment.exchanges.push(ExchangeSpec {
        kind: ExchangeKind::Passthrough,
        partition_keys: vec![],
        source_fragment: FragmentId(0),
        source: OperatorId(sink.0),
        target_fragment: FragmentId(1),
        target: OperatorId(0),
    });

    let mut target = Fragment::new(FragmentId(1));
    let remote = target.add_operator(ExecOp::Source(SourceKind::RemoteScan));
    let sink = target.add_operator(ExecOp::Sink(SinkKind::Result));
    target.operator_mut(sink).inputs = vec![PortRef::new(remote, 0)];
    target.sources.push(remote);
    target.sinks.push(sink);

    let mut plan = ExecutionPlan::new(FragmentId(1));
    plan.add_fragment(source_fragment);
    plan.add_fragment(target);
    plan
}

fn chunk(rows: usize) -> ArrowChunk {
    let values = (0..rows as i64).map(Value::Int).collect::<Vec<_>>();
    ArrowChunk::from_value_chunk(&Chunk::new(vec![values]).unwrap()).unwrap()
}

fn rows(chunks: &[ArrowChunk]) -> Vec<i64> {
    chunks
        .iter()
        .flat_map(|chunk| {
            let values = chunk.to_value_chunk().unwrap();
            let column = values.column(0).unwrap().to_vec();
            column
                .into_iter()
                .map(|value| value.as_i64().unwrap())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn replicas_run_concurrently_and_match_the_sequential_result() {
    let plan = plan();
    let schedule = Schedule::round_robin_with_degrees(
        &plan,
        1,
        &[
            FragmentDegree {
                fragment: FragmentId(0),
                degree: 1,
            },
            FragmentDegree {
                fragment: FragmentId(1),
                degree: 4,
            },
        ],
    )
    .unwrap();

    let sequential = FlowRunner::new()
        .run(&plan, None, |_, inputs| {
            Ok(if inputs.is_empty() {
                vec![chunk(8)]
            } else {
                inputs
            })
        })
        .unwrap();
    let expected = rows(&sequential[&FragmentId(1)]);
    assert_eq!(expected, (0..8).collect::<Vec<_>>());

    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let mut runner = FlowRunner::new();
    let output = runner
        .run_parallel(&plan, Some(&schedule), {
            let active = Arc::clone(&active);
            let max_active = Arc::clone(&max_active);
            move |_, inputs| {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(30));
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(if inputs.is_empty() {
                    vec![chunk(8)]
                } else {
                    inputs
                })
            }
        })
        .unwrap();

    assert!(
        max_active.load(Ordering::SeqCst) >= 2,
        "fragment replicas must overlap, saw {}",
        max_active.load(Ordering::SeqCst)
    );
    let produced = &output[&FragmentId(1)];
    assert_eq!(produced.len(), 4, "one morsel per replica");
    assert_eq!(rows(produced), expected, "morsel order preserves rows");
    assert_eq!(runner.pending(), 0);
}

#[test]
fn a_single_replica_is_the_sequential_path() {
    let plan = plan();
    let schedule = Schedule::round_robin_with_degrees(
        &plan,
        1,
        &[
            FragmentDegree {
                fragment: FragmentId(0),
                degree: 1,
            },
            FragmentDegree {
                fragment: FragmentId(1),
                degree: 1,
            },
        ],
    )
    .unwrap();
    let mut runner = FlowRunner::new();
    let output = runner
        .run_parallel(&plan, Some(&schedule), |_, _| Ok(vec![chunk(5)]))
        .unwrap();
    assert_eq!(rows(&output[&FragmentId(0)]), (0..5).collect::<Vec<_>>());
}
