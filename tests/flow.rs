use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::exec_plan::{
    ExchangeKind, ExchangeSpec, ExecOp, ExecutionPlan, Fragment, FragmentId, OperatorId, PortRef,
    SinkKind, SourceKind,
};
use dendro_ir::fault::RetryPolicy;
use dendro_ir::flow::{plan_flows, plan_flows_with_schedule, FlowRouter, FlowRunner, FlowStream};
use dendro_ir::schedule::Schedule;
use dendro_ir::scalar::Value;
use dendro_ir::vm::Chunk;

fn plan_with(kind: ExchangeKind, keys: Vec<u32>) -> ExecutionPlan {
    let mut plan = ExecutionPlan::new(FragmentId(0));
    for id in 0..2 {
        let mut fragment = Fragment::new(FragmentId(id));
        let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
        let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
        fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
        fragment.sources.push(source);
        fragment.sinks.push(sink);
        if id == 0 {
            fragment.exchanges.push(ExchangeSpec {
                kind,
                partition_keys: keys.clone(),
                source_fragment: FragmentId(0),
                target_fragment: FragmentId(1),
                source: OperatorId(1),
                target: OperatorId(0),
            });
        }
        plan.add_fragment(fragment);
    }
    plan
}

fn chain_plan() -> ExecutionPlan {
    let mut plan = ExecutionPlan::new(FragmentId(0));
    for id in 0..2 {
        let mut fragment = Fragment::new(FragmentId(id));
        let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
        let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
        fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
        fragment.sources.push(source);
        fragment.sinks.push(sink);
        if id == 0 {
            fragment.exchanges.push(ExchangeSpec {
                kind: ExchangeKind::Gather,
                partition_keys: vec![],
                source_fragment: FragmentId(0),
                target_fragment: FragmentId(1),
                source: OperatorId(1),
                target: OperatorId(0),
            });
        }
        plan.add_fragment(fragment);
    }
    plan
}

fn number_chunk(values: Vec<i64>) -> ArrowChunk {
    ArrowChunk::from_value_chunk(
        &Chunk::new(vec![values.into_iter().map(Value::Int).collect()]).unwrap(),
    )
    .unwrap()
}

#[test]
fn runner_moves_chunks_along_the_flow() {
    let plan = chain_plan();
    let mut runner = FlowRunner::new();
    let mut seen: Vec<(FragmentId, usize)> = Vec::new();
    let outputs = runner
        .run(&plan, None, |fragment, inputs| {
            seen.push((fragment, inputs.len()));
            Ok(vec![number_chunk(vec![fragment.0 as i64])])
        })
        .unwrap();

    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], (FragmentId(0), 0), "source runs first, no inputs");
    assert_eq!(seen[1], (FragmentId(1), 1), "target receives one chunk");
    assert_eq!(outputs.len(), 2);
    assert_eq!(runner.pending(), 0);
}

#[test]
fn hash_router_splits_rows_across_targets() {
    let mut plan = ExecutionPlan::new(FragmentId(0));
    let mut source_fragment = Fragment::new(FragmentId(0));
    let source = source_fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let sink0 = source_fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    source_fragment.operator_mut(sink0).inputs = vec![PortRef::new(source, 0)];
    source_fragment.sources.push(source);
    source_fragment.sinks.push(sink0);
    for target in 1..3 {
        source_fragment.exchanges.push(ExchangeSpec {
            kind: ExchangeKind::Hash,
            partition_keys: vec![0],
            source_fragment: FragmentId(0),
            target_fragment: FragmentId(target),
            source: OperatorId(1),
            target: OperatorId(0),
        });
        let mut fragment = Fragment::new(FragmentId(target));
        let source = fragment.add_operator(ExecOp::Source(SourceKind::RemoteScan));
        let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
        fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
        fragment.sources.push(source);
        fragment.sinks.push(sink);
        plan.add_fragment(fragment);
    }
    plan.add_fragment(source_fragment);

    let mut runner = FlowRunner::new();
    let mut received: Vec<usize> = Vec::new();
    runner
        .run(&plan, None, |fragment, inputs| {
            if fragment == FragmentId(0) {
                return Ok(vec![number_chunk(vec![1, 2, 3, 4, 5, 6])]);
            }
            let rows: usize = inputs.iter().map(|chunk| chunk.len()).sum();
            received.push(rows);
            Ok(Vec::new())
        })
        .unwrap();
    assert_eq!(received.len(), 2);
    assert_eq!(received.iter().sum::<usize>(), 6, "all rows routed once");
    assert!(received[0] > 0 && received[1] > 0, "hash split both ways");
}

#[test]
fn exchange_cycle_is_rejected() {
    let mut plan = ExecutionPlan::new(FragmentId(0));
    for id in 0..2 {
        let mut fragment = Fragment::new(FragmentId(id));
        let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
        let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
        fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
        fragment.sources.push(source);
        fragment.sinks.push(sink);
        fragment.exchanges.push(ExchangeSpec {
            kind: ExchangeKind::Gather,
            partition_keys: vec![],
            source_fragment: FragmentId(id),
            target_fragment: FragmentId(1 - id),
            source: OperatorId(1),
            target: OperatorId(0),
        });
        plan.add_fragment(fragment);
    }
    let mut runner = FlowRunner::new();
    let error = runner
        .run(&plan, None, |_, _| Ok(Vec::new()))
        .expect_err("cycle");
    assert!(error.contains("cycle"), "{error}");
}

#[test]
fn runner_passes_the_schedule_through() {
    let plan = chain_plan();
    let schedule = Schedule::round_robin(&plan, 2).unwrap();
    let flows = plan_flows_with_schedule(&plan, Some(&schedule)).unwrap();
    assert!(flows[0].source_node.is_some());
    assert!(flows[0].target_node.is_some());
}

#[test]
fn gather_is_ordered_and_broadcast_is_mirrored() {
    let gather = plan_flows(&plan_with(ExchangeKind::Gather, vec![])).unwrap();
    assert_eq!(gather[0].stream, FlowStream::Ordered);
    let broadcast = plan_flows(&plan_with(ExchangeKind::Broadcast, vec![])).unwrap();
    assert_eq!(broadcast[0].router, FlowRouter::Mirror);
}

#[test]
fn runner_checkpoint_records_epoch_and_completed_fragments() {
    let plan = plan_with(ExchangeKind::Gather, Vec::new());
    let mut runner = FlowRunner::new();
    runner
        .run(&plan, None, |_fragment, inputs| Ok(inputs))
        .expect("run");
    let checkpoint = runner.checkpoint();
    assert_eq!(checkpoint.epoch, 2, "one epoch per executed fragment");
    assert_eq!(checkpoint.pending, 0);
    assert_eq!(checkpoint.completed.len(), 2);
    assert_eq!(runner.epoch(), 2);
}


#[test]
fn runner_retries_a_failed_fragment_with_the_shared_policy() {
    let plan = chain_plan();
    let mut runner = FlowRunner::new().with_retry(RetryPolicy::new(2, 0));
    let mut attempts = 0usize;
    let outputs = runner
        .run(&plan, None, |fragment, _inputs| {
            if fragment == FragmentId(1) {
                attempts += 1;
                if attempts == 1 {
                    return Err("transient failure".to_string());
                }
            }
            Ok(vec![number_chunk(vec![fragment.0 as i64])])
        })
        .expect("retry succeeds");
    assert_eq!(attempts, 2);
    assert_eq!(outputs.len(), 2);
}

#[test]
fn a_failed_fragment_can_be_retried_without_replaying_completed_ones() {
    let plan = chain_plan();
    let mut runner = FlowRunner::new();
    let mut attempts = 0usize;
    let mut source_runs = 0usize;
    let error = runner
        .run(&plan, None, |fragment, _inputs| {
            if fragment == FragmentId(0) {
                source_runs += 1;
            } else {
                attempts += 1;
                if attempts == 1 {
                    return Err("transient exchange failure".to_string());
                }
            }
            Ok(vec![number_chunk(vec![fragment.0 as i64])])
        })
        .expect_err("first attempt fails");
    assert!(error.contains("transient"), "{error}");
    assert_eq!(source_runs, 1);
    assert_eq!(attempts, 1);

    let checkpoint = runner.checkpoint();
    assert_eq!(checkpoint.completed, vec![FragmentId(0)]);

    // Inputs routed before the failure are still queued, so retrying the same
    // runner resumes at fragment 1 rather than re-scanning fragment 0.
    let outputs = runner
        .run(&plan, None, |fragment, _inputs| {
            if fragment == FragmentId(0) {
                source_runs += 1;
            } else {
                attempts += 1;
            }
            Ok(vec![number_chunk(vec![fragment.0 as i64])])
        })
        .expect("retry succeeds");
    assert_eq!(source_runs, 1, "completed fragment is not replayed");
    assert_eq!(attempts, 2);
    assert_eq!(outputs.len(), 1, "only the retried fragment runs");
    assert!(outputs.contains_key(&FragmentId(1)));
    assert_eq!(runner.pending(), 0);
}

#[test]
fn resumed_runner_skips_completed_fragments() {
    let plan = plan_with(ExchangeKind::Gather, Vec::new());
    let mut first = FlowRunner::new();
    first
        .run(&plan, None, |_fragment, inputs| Ok(inputs))
        .expect("first run");
    let checkpoint = first.checkpoint();

    let mut resumed = FlowRunner::new();
    resumed.resume(&checkpoint);
    let mut called = 0usize;
    let outputs = resumed
        .run(&plan, None, |_fragment, inputs| {
            called += 1;
            Ok(inputs)
        })
        .expect("resume");
    assert_eq!(called, 0, "all fragments already completed");
    assert!(outputs.is_empty());
    assert_eq!(resumed.epoch(), checkpoint.epoch);
}

