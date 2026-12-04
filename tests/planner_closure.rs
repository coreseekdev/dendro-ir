//! H43: feedback loop, plan-cache admission and stats freshness.

use dendro_ir::analyze::{AnalyzeJob, StatsCatalog};
use dendro_ir::cost::CostModel;
use dendro_ir::feedback::{should_admit_plan, AdaptivePlanner, FeedbackKey};
use dendro_ir::scalar::Value;

#[test]
fn repeated_misestimation_triggers_reoptimization() {
    let mut planner = AdaptivePlanner::new(CostModel::new());
    let key = FeedbackKey::new(7, 1);
    assert!(!planner.observe(key, 100.0, 400.0, 0.5));
    assert!(planner.observe(key, 100.0, 400.0, 0.5));
    assert_eq!(planner.reopt_count, 1);
    assert!(planner.model.scan_cpu_per_row > 1.0, "cost model was calibrated");
}

#[test]
fn cache_admission_requires_reuse_and_bounded_cost() {
    assert!(should_admit_plan(100.0, 2));
    assert!(!should_admit_plan(100.0, 1));
    assert!(!should_admit_plan(2_000_000.0, 10));
}

#[test]
fn stats_catalog_reports_stale_tables() {
    let rows = |count: usize| {
        (0..count)
            .map(|index| vec![Value::Int(index as i64)])
            .collect::<Vec<_>>()
    };
    let mut catalog = StatsCatalog::new();
    assert!(catalog.stale("orders", 10, 0.10));
    catalog.publish("orders", AnalyzeJob::new(["id"]).run(&rows(100)));
    assert!(!catalog.stale("orders", 105, 0.10));
    assert!(catalog.stale("orders", 120, 0.10));
}
