//! H18: retry budgets, credit backpressure, worker health and resource limits.

use std::collections::BTreeMap;

use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::fault::{
    Cluster, CreditWindow, Node, ResourceLimit, ResourceUsage, RetryPolicy, Task, TaskState,
};
use dendro_ir::flow::FlowRunner;
use dendro_ir::schedule::{NodeId, Schedule};
use dendro_ir::security::{QuotaError, TenantAdmission, TenantQuota};

#[test]
fn retry_budget_is_consumed_and_tasks_fail_when_exhausted() {
    let policy = RetryPolicy::new(2, 10);
    let mut task = Task::new(7, NodeId(1), policy);
    task.start();
    assert_eq!(task.state, TaskState::Running);
    task.fail();
    assert_eq!(task.state, TaskState::Retrying);
    task.start();
    task.fail();
    assert_eq!(task.state, TaskState::Retrying, "one retry left after the first");
    task.start();
    task.fail();
    assert_eq!(task.state, TaskState::Failed);
    task.succeed();
    assert_eq!(task.state, TaskState::Done);
}

#[test]
fn credit_window_blocks_at_capacity_and_reopens_on_release() {
    let mut window = CreditWindow::new(2);
    assert!(window.acquire());
    assert!(window.acquire());
    assert!(!window.acquire(), "saturated");
    assert!(window.is_saturated());
    assert_eq!(window.in_flight(), 2);
    window.release();
    assert!(!window.is_saturated());
    assert!(window.acquire());
    assert_eq!(window.in_flight(), 2);
}

#[test]
fn memory_and_spill_limits_are_enforced() {
    let limit = ResourceLimit {
        max_memory_bytes: 100,
        max_spill_bytes: 50,
    };
    let mut usage = ResourceUsage::default();
    assert!(usage.reserve_memory(60, limit));
    assert!(!usage.reserve_memory(50, limit), "would exceed memory");
    assert!(usage.spill(40, limit));
    assert_eq!(usage.memory_bytes, 20);
    assert_eq!(usage.spill_bytes, 40);
    assert!(!usage.spill(20, limit), "would exceed spill budget");
    usage.release_memory(20);
    assert_eq!(usage.memory_bytes, 0);
}

fn single_fragment_plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn shared_tenant_admission_limits_concurrency_and_memory() {
    let admission = TenantAdmission::new(TenantQuota::new("acme", 100, 1));
    let guard = admission.admit(60).expect("first query");
    assert_eq!(admission.usage().concurrency, 1);
    assert_eq!(admission.usage().memory_bytes, 60);
    assert_eq!(admission.admit(10).unwrap_err(), QuotaError::Concurrency);

    drop(guard);
    assert_eq!(admission.usage(), Default::default());

    let memory = TenantAdmission::new(TenantQuota::new("acme", 100, 2));
    let first = memory.admit(60).expect("concurrency available");
    assert_eq!(memory.admit(50).unwrap_err(), QuotaError::Memory);
    drop(first);
}

#[test]
fn flow_runner_admits_and_releases_a_tenant_slot() {
    let plan = single_fragment_plan();
    let admission = TenantAdmission::new(TenantQuota::new("acme", 100, 1));
    let held = admission.admit(10).expect("another query holds the slot");

    let mut runner = FlowRunner::new().with_quota(admission.clone(), 20);
    let error = runner
        .run(&plan, None, |_, _| Ok(Vec::new()))
        .expect_err("quota saturated");
    assert!(error.contains("tenant quota"), "{error}");

    drop(held);
    runner
        .run(&plan, None, |_, _| Ok(Vec::new()))
        .expect("slot released");
    assert_eq!(
        runner.quota_usage(),
        Some(Default::default()),
        "the run releases its slot"
    );
}

#[test]
fn schedule_can_move_a_fragment_to_a_healthy_node() {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);

    let mut schedule = Schedule::round_robin(&plan, 3).expect("schedule");
    assert_eq!(schedule.node(FragmentId(0)), Some(NodeId(0)));
    schedule.reassign(FragmentId(0), NodeId(2)).expect("reassign");
    assert_eq!(schedule.node(FragmentId(0)), Some(NodeId(2)));
    assert!(schedule.reassign(FragmentId(0), NodeId(9)).is_err());
}

#[test]
fn failed_workers_leave_the_available_set_and_reassignment_picks_least_loaded() {
    let mut cluster = Cluster::new();
    cluster.add(Node::coordinator(NodeId(9)));
    for id in 0..3 {
        cluster.add(Node::worker(NodeId(id)));
    }
    assert_eq!(cluster.available_workers().len(), 3);
    assert!(cluster.fail(NodeId(1)));
    assert_eq!(cluster.available_workers(), vec![NodeId(0), NodeId(2)]);

    let mut load = BTreeMap::new();
    load.insert(0, 5);
    load.insert(2, 1);
    assert_eq!(cluster.reassign(&load), Some(NodeId(2)));
    cluster.fail(NodeId(0));
    cluster.fail(NodeId(2));
    assert_eq!(cluster.available_workers(), Vec::<NodeId>::new());
    assert_eq!(cluster.reassign(&load), None);
    assert!(cluster.heal(NodeId(1)));
    assert_eq!(cluster.reassign(&load), Some(NodeId(1)));
}
