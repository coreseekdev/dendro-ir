//! H32: class isolation and compaction throttling.

use dendro_ir::workload::{WorkloadClass, WorkloadLimits, WorkloadQueue};

fn limits() -> WorkloadLimits {
    WorkloadLimits::new(
        [
            (WorkloadClass::Tp, 1),
            (WorkloadClass::Ap, 2),
            (WorkloadClass::Streaming, 1),
        ],
        10,
    )
}

#[test]
fn a_saturated_ap_class_does_not_block_tp() {
    let limits = limits();
    let mut queue = WorkloadQueue::new();
    assert!(queue.admit(WorkloadClass::Ap, &limits).is_ok());
    assert!(queue.admit(WorkloadClass::Ap, &limits).is_ok());
    let error = queue
        .admit(WorkloadClass::Ap, &limits)
        .expect_err("AP limit");
    assert!(error.contains("Ap limit"), "{error}");

    assert!(queue.admit(WorkloadClass::Tp, &limits).is_ok(), "TP has its own slot");
    assert_eq!(queue.active(WorkloadClass::Tp), 1);
    queue.release(WorkloadClass::Tp);
    assert_eq!(queue.active(WorkloadClass::Tp), 0);

    queue.release(WorkloadClass::Ap);
    assert!(queue.admit(WorkloadClass::Ap, &limits).is_ok());
}

#[test]
fn compaction_is_limited_per_tick() {
    let limits = limits();
    let mut queue = WorkloadQueue::new();
    assert_eq!(queue.compaction_allowance(&limits, 15), 10);
    assert_eq!(queue.compaction_allowance(&limits, 5), 0);
    queue.new_tick();
    assert_eq!(queue.compaction_allowance(&limits, 4), 4);
    assert_eq!(queue.compaction_allowance(&limits, 4), 4);
    assert_eq!(queue.compaction_allowance(&limits, 4), 2);
}

#[test]
fn streaming_has_its_own_limit() {
    let limits = limits();
    let mut queue = WorkloadQueue::new();
    assert!(queue.admit(WorkloadClass::Streaming, &limits).is_ok());
    assert!(queue.admit(WorkloadClass::Streaming, &limits).is_err());
    assert!(queue.admit(WorkloadClass::Tp, &limits).is_ok());
}
