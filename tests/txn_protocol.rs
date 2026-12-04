//! H24: TSO monotonicity, global snapshots and 2PC recovery points.

use std::collections::BTreeMap;

use dendro_ir::txn_protocol::{Decision, GlobalSnapshot, TimestampOracle, TwoPhaseCommit};

#[test]
fn tso_is_monotonic_across_batches_and_restore() {
    let mut oracle = TimestampOracle::new(4);
    let mut last = 0;
    for _ in 0..25 {
        let timestamp = oracle.next_timestamp();
        assert!(timestamp > last);
        last = timestamp;
    }
    assert_eq!(oracle.watermark(), last);

    let watermark = oracle.watermark();
    oracle.restore(watermark + 10).expect("restore");
    assert!(oracle.next_timestamp() > watermark + 10);
    assert!(oracle.restore(1).is_err(), "time never goes backwards");
}

#[test]
fn commit_requires_every_participant_to_prepare() {
    let mut txn = TwoPhaseCommit::new(["a", "b"]);
    assert!(txn.decide(Decision::Commit).is_err());
    assert!(txn.decide(Decision::Abort).is_ok());
    assert_eq!(txn.deliver(), 0, "unprepared participants are not notified");

    let mut txn = TwoPhaseCommit::new(["a", "b"]);
    assert!(txn.prepare());
    txn.decide(Decision::Commit).expect("commit");
    assert_eq!(txn.deliver(), 2);
    assert!(txn.all_decided());
}

#[test]
fn recovery_after_prepare_without_a_decision_commits_or_aborts() {
    let mut txn = TwoPhaseCommit::new(["a", "b", "c"]);
    txn.prepare();
    assert!(txn.decision.is_none());
    assert_eq!(txn.recover(Decision::Commit), 3);
    assert!(txn.participants.iter().all(|participant| participant.decision == Some(Decision::Commit)));

    let mut txn = TwoPhaseCommit::new(["a"]);
    txn.prepare();
    assert_eq!(txn.recover(Decision::Abort), 1);
    assert_eq!(txn.participants[0].decision, Some(Decision::Abort));
}

#[test]
fn recovery_after_the_decision_is_idempotent() {
    let mut txn = TwoPhaseCommit::new(["a", "b"]);
    txn.prepare();
    txn.decide(Decision::Commit).expect("decision");
    assert_eq!(txn.recover(Decision::Abort), 2);
    assert_eq!(txn.recover(Decision::Commit), 0, "logged commit wins");
    assert!(
        txn.participants
            .iter()
            .all(|participant| participant.decision == Some(Decision::Commit))
    );
}

#[test]
fn global_snapshot_bounds_visibility_per_branch() {
    let snapshot = GlobalSnapshot::new(5, BTreeMap::from([("main".to_string(), 3)]));
    assert!(snapshot.visible(5));
    assert!(!snapshot.visible(6));
    assert!(snapshot.branch_visible("main", 3));
    assert!(!snapshot.branch_visible("main", 4));
    assert!(snapshot.branch_visible("feature", 5));
}
