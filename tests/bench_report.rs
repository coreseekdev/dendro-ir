//! H35: percentile math, deterministic run and regression gate.

use dendro_ir::bench::{gate, percentile, run, BenchConfig, BenchReport};

#[test]
fn percentiles_use_the_nearest_rank() {
    let sorted = [1u64, 2, 3, 4, 5];
    assert_eq!(percentile(&sorted, 0.0), 1);
    assert_eq!(percentile(&sorted, 0.5), 3);
    assert_eq!(percentile(&sorted, 1.0), 5);
    assert_eq!(percentile(&[], 0.5), 0);
}

#[test]
fn a_small_run_is_deterministic_in_shape() {
    let config = BenchConfig {
        tp_ops: 50,
        ap_rows: 100,
        ap_batches: 4,
    };
    let first = run(config);
    let second = run(config);
    assert_eq!(first.ap_rows, 100);
    assert_eq!(first.ap_groups, 4);
    assert!(first.tp_p50_us <= first.tp_p99_us);
    assert!(second.tp_p50_us <= second.tp_p99_us);
    assert!(first.tp_ops_per_sec > 0.0);
    assert!(first.to_json().contains("tp_p99_us"));
}

#[test]
fn the_gate_rejects_regressions() {
    let baseline = BenchReport {
        tp_ops_per_sec: 1_000.0,
        tp_p50_us: 10,
        tp_p99_us: 100,
        ap_ms: 5.0,
        ap_rows: 100,
        ap_groups: 4,
    };
    let same = baseline.clone();
    gate(&baseline, &same, 0.10, 0.90).expect("no regression");

    let slower = BenchReport {
        tp_p99_us: 150,
        ..baseline.clone()
    };
    assert!(gate(&baseline, &slower, 0.10, 0.90).is_err());

    let less_throughput = BenchReport {
        tp_ops_per_sec: 800.0,
        ..baseline.clone()
    };
    assert!(gate(&baseline, &less_throughput, 0.10, 0.90).is_err());
}
