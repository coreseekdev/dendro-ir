//! H18: retry budgets, credit backpressure, worker health and resource limits.

use std::collections::BTreeMap;

use dendro_ir::fault::{
    Cluster, CreditWindow, Node, ResourceLimit, ResourceUsage, RetryPolicy, Task, TaskState,
};
use dendro_ir::schedule::NodeId;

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
