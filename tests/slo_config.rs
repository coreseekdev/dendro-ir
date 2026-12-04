//! H51: SLO config, regression gate and trend classification.

use dendro_ir::slo::{
    ci_gate, classify, evaluate_config, BenchTrend, SloConfig, SloReport, SloTargets,
};

fn base() -> SloReport {
    SloReport {
        tp_p99_us: 1_000,
        ap_p95_ms: 2_000.0,
        recovery_ms: 10_000,
    }
}

fn config(baseline: Option<SloReport>) -> SloConfig {
    SloConfig {
        targets: SloTargets {
            tp_p99_us: 1_500,
            ap_p95_ms: 2_500.0,
            recovery_ms: 20_000,
        },
        max_regression: 0.10,
        baseline,
    }
}

#[test]
fn config_checks_absolute_and_relative_limits() {
    let ok = SloReport {
        tp_p99_us: 1_050,
        ap_p95_ms: 2_100.0,
        recovery_ms: 15_000,
    };
    assert!(evaluate_config(config(Some(base())), ok).is_empty());

    let regressed = SloReport {
        tp_p99_us: 1_300,
        ..base()
    };
    let violations = evaluate_config(config(Some(base())), regressed);
    assert!(violations.iter().any(|v| v.metric == "tp_p99_regression"));
    assert!(ci_gate(config(Some(base())), regressed).is_err());

    let absolute = SloReport {
        tp_p99_us: 2_000,
        ..base()
    };
    let violations = evaluate_config(config(None), absolute);
    assert!(violations.iter().any(|v| v.metric == "tp_p99_us"));
}

#[test]
fn trend_classification_uses_a_band() {
    assert_eq!(classify(1_000, 800, 0.10), BenchTrend::Improved);
    assert_eq!(classify(1_000, 1_050, 0.10), BenchTrend::Flat);
    assert_eq!(classify(1_000, 1_300, 0.10), BenchTrend::Regressed);
    assert_eq!(classify(0, 1_300, 0.10), BenchTrend::Flat);
}
