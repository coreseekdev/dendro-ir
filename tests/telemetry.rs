//! H20: metrics, trace spans and wait events.

use dendro_ir::telemetry::{MetricKind, Metrics, Span, Trace, WaitProfile};

#[test]
fn metrics_record_counters_gauges_and_labels() {
    let mut metrics = Metrics::default();
    metrics.record("rows_read", MetricKind::Counter, 10.0, [("table", "orders")]);
    metrics.record("rows_read", MetricKind::Counter, 5.0, [("table", "orders")]);
    metrics.record("queue_depth", MetricKind::Gauge, 3.0, Vec::<(String, String)>::new());
    assert_eq!(metrics.counter_sum("rows_read"), 15.0);
    assert_eq!(metrics.latest("queue_depth"), Some(3.0));
    assert_eq!(metrics.len(), 3);
}

#[test]
fn traces_link_children_to_parents() {
    let mut trace = Trace::default();
    trace.push(Span {
        trace_id: "t1".into(),
        span_id: 1,
        parent: None,
        name: "query".into(),
        elapsed_us: 100,
    });
    trace.push(Span {
        trace_id: "t1".into(),
        span_id: 2,
        parent: Some(1),
        name: "scan".into(),
        elapsed_us: 40,
    });
    trace.push(Span {
        trace_id: "t1".into(),
        span_id: 3,
        parent: Some(1),
        name: "exchange".into(),
        elapsed_us: 30,
    });
    assert_eq!(trace.roots().count(), 1);
    assert_eq!(trace.children(1).count(), 2);
    assert_eq!(trace.total_elapsed_us(), 170);
}

#[test]
fn wait_profile_sums_by_event_kind() {
    let mut waits = WaitProfile::default();
    waits.record("io", 10);
    waits.record("network", 5);
    waits.record("io", 7);
    assert_eq!(waits.elapsed("io"), 17);
    assert_eq!(waits.elapsed("network"), 5);
    assert_eq!(waits.elapsed("lock"), 0);
}
