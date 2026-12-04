//! H38: cardinality feedback, plan mode choice and stats freshness.

use dendro_ir::feedback::{choose_mode, FeedbackKey, FeedbackStore, PlanMode, StatsFreshness};

#[test]
fn feedback_detects_persistent_misestimation() {
    let key = FeedbackKey::new(42, 7);
    let mut store = FeedbackStore::new();
    store.record(key, 100.0, 400.0, 1.0);
    assert_eq!(store.ratio(&key), Some(4.0));
    assert!(store.should_reopt(&key, 0.5, 1));
    assert!(!store.should_reopt(&key, 0.5, 2));

    store.record(key, 100.0, 100.0, 0.5);
    assert_eq!(store.ratio(&key), Some(2.5), "EWMA halves the old error");
    assert_eq!(store.samples(&key), 2);

    let unknown = FeedbackKey::new(1, 1);
    assert_eq!(store.ratio(&unknown), None);
    assert!(!store.should_reopt(&unknown, 0.5, 1));
}

#[test]
fn auto_prefers_generic_only_when_it_is_close_enough() {
    assert_eq!(choose_mode(PlanMode::Auto, 120.0, 100.0, 1.2), PlanMode::ForceGeneric);
    assert_eq!(choose_mode(PlanMode::Auto, 130.0, 100.0, 1.2), PlanMode::ForceCustom);
    assert_eq!(choose_mode(PlanMode::ForceCustom, 10.0, 100.0, 1.2), PlanMode::ForceCustom);
    assert_eq!(choose_mode(PlanMode::ForceGeneric, 100.0, 10.0, 1.2), PlanMode::ForceGeneric);
}

#[test]
fn stats_freshness_uses_relative_row_change() {
    assert!(!StatsFreshness::new(1000, 1050, 0.10).stale());
    assert!(StatsFreshness::new(1000, 1200, 0.10).stale());
    assert!(StatsFreshness::new(0, 1, 0.10).stale());
    assert!(!StatsFreshness::new(0, 0, 0.10).stale());
}
