//! H29: backup/PITR, health status, metrics export and upgrade windows.

use dendro_ir::bitcode::VersionPolicy;
use dendro_ir::lifecycle::SegmentSet;
use dendro_ir::runbook::{export_metrics, Backup, HealthReport, HealthStatus, UpgradeWindow};
use dendro_ir::scalar::Value;
use dendro_ir::telemetry::{MetricKind, Metrics};
use dendro_ir::wal::{StorageCheckpoint, WalRecord, WriteAheadLog};

fn record(key: i64, commit: i64, value: i64) -> WalRecord {
    WalRecord::Insert {
        table: 1,
        key,
        commit,
        row: vec![Value::Int(value)],
    }
}

#[test]
fn backup_restores_the_tail_and_pitr_stops_at_a_commit() {
    let mut wal = WriteAheadLog::new();
    wal.append(record(1, 1, 10));
    wal.append(record(2, 2, 20));
    wal.append(record(3, 3, 30));
    let checkpoint = StorageCheckpoint::new(0, 0, SegmentSet::new());
    let backup = Backup::capture(&checkpoint, &wal);

    let restored = backup.restore();
    assert_eq!(restored.row_at(1, 3, 3), Some(vec![Value::Int(30)]));
    assert!(restored.row_at(1, 1, 3).is_some());

    let pitr = backup.restore_to(2);
    assert!(pitr.row_at(1, 2, 3).is_some());
    assert_eq!(pitr.row_at(1, 3, 3), None, "commit 3 is after the target");
}

#[test]
fn health_reports_degraded_and_unhealthy() {
    assert_eq!(
        HealthReport::new()
            .check("disk", true)
            .check("network", true)
            .status(),
        HealthStatus::Healthy
    );
    assert_eq!(
        HealthReport::new()
            .check("disk", true)
            .check("network", false)
            .status(),
        HealthStatus::Degraded
    );
    assert_eq!(
        HealthReport::new()
            .check("disk", false)
            .check("network", false)
            .status(),
        HealthStatus::Unhealthy
    );
}

#[test]
fn metrics_export_uses_prometheus_text_format() {
    let mut metrics = Metrics::default();
    metrics.record(
        "rows_read",
        MetricKind::Counter,
        10.0,
        [("table", "orders")],
    );
    let text = export_metrics(&metrics);
    assert_eq!(text, "rows_read{table=\"orders\"} 10\n");
}

#[test]
fn upgrade_window_allows_old_reads_but_only_new_writes() {
    let window = UpgradeWindow {
        policy: VersionPolicy::new(2, 0),
        write: 2,
    };
    assert!(window.can_read(1));
    assert!(window.can_read(2));
    assert!(!window.can_read(3));
    assert!(window.can_write(2));
    assert!(!window.can_write(1));
    assert!(!window.can_write(3));
}
