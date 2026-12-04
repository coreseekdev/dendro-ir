//! H45: SLO evaluation, rolling upgrade state machine and backup drill.

use dendro_ir::lifecycle::SegmentSet;
use dendro_ir::runbook::Backup;
use dendro_ir::scalar::Value;
use dendro_ir::slo::{evaluate, RollingUpgrade, SloReport, SloTargets, UpgradePhase};
use dendro_ir::wal::{StorageCheckpoint, WalRecord, WriteAheadLog};

#[test]
fn slo_violations_are_reported_per_metric() {
    let targets = SloTargets {
        tp_p99_us: 1_000,
        ap_p95_ms: 2_000.0,
        recovery_ms: 30_000,
    };
    let ok = SloReport {
        tp_p99_us: 900,
        ap_p95_ms: 1_500.0,
        recovery_ms: 20_000,
    };
    assert!(evaluate(targets, ok).is_empty());

    let bad = SloReport {
        tp_p99_us: 1_500,
        ap_p95_ms: 2_500.0,
        recovery_ms: 40_000,
    };
    let violations = evaluate(targets, bad);
    assert_eq!(violations.len(), 3);
    assert_eq!(violations[0].metric, "tp_p99_us");
}

#[test]
fn rolling_upgrade_moves_writes_from_old_to_new() {
    let mut upgrade = RollingUpgrade::new(1, 2);
    assert!(upgrade.can_read(1) && upgrade.can_read(2));
    assert!(upgrade.can_write(1));
    assert!(!upgrade.can_write(2));

    assert!(upgrade.advance());
    assert_eq!(upgrade.phase, UpgradePhase::Drain);
    assert!(upgrade.can_write(1));

    assert!(upgrade.advance());
    assert_eq!(upgrade.phase, UpgradePhase::Switch);
    assert!(upgrade.can_write(2));
    assert!(!upgrade.can_write(1));

    assert!(upgrade.advance());
    assert!(upgrade.is_done());
    assert!(!upgrade.advance());
    assert!(upgrade.can_read(1), "old snapshots remain readable at the end");
}

#[test]
fn a_backup_drill_restores_to_the_target_commit() {
    let mut wal = WriteAheadLog::new();
    for commit in 1..=3 {
        wal.append(WalRecord::Insert {
            table: 1,
            key: commit,
            commit,
            row: vec![Value::Int(commit)],
        });
    }
    let backup = Backup::capture(&StorageCheckpoint::new(0, 0, SegmentSet::new()), &wal);
    let recovered = backup.restore_to(2);
    assert!(recovered.row_at(1, 2, 3).is_some());
    assert_eq!(recovered.row_at(1, 3, 3), None);
}
