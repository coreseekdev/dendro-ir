use dendro_ir::exec_plan::{ExchangeKind, ExchangeSpec, ExecutionPlan, Fragment, FragmentId, OperatorId};
use dendro_ir::parallel::{validate_parallelism, FragmentDegree};

fn make_plan(keys: Vec<u32>, kind: ExchangeKind) -> ExecutionPlan {
    let mut source = Fragment::new(FragmentId(0));
    source.exchanges.push(ExchangeSpec {
        kind,
        partition_keys: keys,
        source_fragment: FragmentId(0),
        source: OperatorId(0),
        target_fragment: FragmentId(1),
        target: OperatorId(0),
    });
    let target = Fragment::new(FragmentId(1));
    let mut plan = ExecutionPlan::new(FragmentId(1));
    plan.add_fragment(source);
    plan.add_fragment(target);
    plan
}

fn degrees(first: u32, second: u32) -> Vec<FragmentDegree> {
    vec![
        FragmentDegree { fragment: FragmentId(0), degree: first },
        FragmentDegree { fragment: FragmentId(1), degree: second },
    ]
}

#[test]
fn hash_exchange_requires_keys_and_positive_degrees() {
    let plan = make_plan(vec![0], ExchangeKind::Hash);
    validate_parallelism(&plan, &degrees(2, 4)).expect("valid");

    let error = validate_parallelism(&plan, &degrees(2, 0)).expect_err("zero degree");
    assert!(error.contains("zero parallelism"), "{error}");

    let no_keys = make_plan(vec![], ExchangeKind::Hash);
    let error = validate_parallelism(&no_keys, &degrees(2, 4)).expect_err("missing keys");
    assert!(error.contains("without keys"), "{error}");

    let short = vec![FragmentDegree { fragment: FragmentId(0), degree: 1 }];
    assert!(validate_parallelism(&plan, &short).is_err());
}

#[test]
fn gather_and_broadcast_feed_a_single_consumer() {
    let gather = make_plan(vec![], ExchangeKind::Gather);
    validate_parallelism(&gather, &degrees(4, 1)).expect("gather to one");
    let error = validate_parallelism(&gather, &degrees(4, 2)).expect_err("gather to many");
    assert!(error.contains("gather"), "{error}");

    let broadcast = make_plan(vec![], ExchangeKind::Broadcast);
    validate_parallelism(&broadcast, &degrees(4, 1)).expect("broadcast to one");
    let error = validate_parallelism(&broadcast, &degrees(4, 3)).expect_err("broadcast to many");
    assert!(error.contains("broadcast"), "{error}");
}
