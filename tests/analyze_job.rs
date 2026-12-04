//! H25: sampling, HLL NDV, stats versioning and cost calibration.

use dendro_ir::analyze::{AnalyzeConfig, AnalyzeJob, StatsCatalog};
use dendro_ir::cost::CostModel;
use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::hll::HllSketch;
use dendro_ir::scalar::Value;
use dendro_ir::session::Session;

fn rows(count: usize) -> Vec<Vec<Value>> {
    (0..count)
        .map(|index| {
            vec![
                Value::Int((index % 10) as i64),
                Value::Text(format!("t{}", index % 4)),
            ]
        })
        .collect()
}

#[test]
fn hll_estimates_distinct_within_error_bounds() {
    let mut sketch = HllSketch::new(12);
    assert_eq!(sketch.estimate(), 0);
    for value in 0..10_000i64 {
        sketch.add(&Value::Int(value));
    }
    let estimate = sketch.estimate() as f64;
    let error = (estimate - 10_000.0).abs() / 10_000.0;
    assert!(error < 0.10, "estimate {estimate} error {error}");

    // Duplicates must not inflate the estimate.
    for _ in 0..1_000 {
        sketch.add(&Value::Int(1));
    }
    let after = sketch.estimate() as f64;
    assert!((after - estimate).abs() / estimate < 0.05);
}

#[test]
fn analyze_job_samples_but_reports_full_row_count() {
    let table = rows(1_000);
    let job = AnalyzeJob::new(["a", "b"]).with_sample(100).with_hll();
    let stats = job.run(&table);
    assert_eq!(stats.rows, 1_000, "row count comes from the table");
    let column = stats.columns.get("a").expect("numeric stats");
    let sampled: u64 = column.buckets.iter().map(|bucket| bucket.count).sum();
    assert_eq!(sampled, 100, "histogram counts the sample");
    let ndv = *stats.ndv.get("a").expect("ndv");
    assert!((ndv as i64 - 10).abs() <= 3, "sampled ndv {ndv}");
}

#[test]
fn publish_bumps_the_version_and_invalidates_session_cache() {
    let mut catalog = StatsCatalog::new();
    let first = catalog.publish("orders", AnalyzeJob::new(["a"]).run(&rows(10)));
    assert_eq!(first, 1);
    let second = catalog.publish("orders", AnalyzeJob::new(["a"]).run(&rows(20)));
    assert_eq!(second, 2);
    assert_eq!(catalog.table("orders").map(|stats| stats.rows), Some(20));

    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);

    let mut session = Session::new("catalog-v1", "main", 4);
    session.cached(&plan).expect("cache plan");
    assert_eq!(session.cache().len(), 1);
    session.set_stats_version(second);
    assert!(session.cache().is_empty(), "new stats drop old plans");
}

#[test]
fn cost_calibration_tracks_observed_rows() {
    let mut model = CostModel::new();
    let before = model.scan_cost(100.0);
    let factor = model.calibrate(100.0, 200.0);
    assert_eq!(factor, 2.0);
    let after = model.scan_cost(100.0);
    assert!((after.cpu - before.cpu * 2.0).abs() < 1e-9);

    assert_eq!(model.calibrate(200.0, 100.0), 0.5);
    let back = model.scan_cost(100.0);
    assert!((back.cpu - before.cpu).abs() < 1e-9);

    // Extreme feedback is clamped to the supported window.
    assert_eq!(model.calibrate(100.0, 1_000.0), 2.0);

    let _ = AnalyzeConfig::default();
}
