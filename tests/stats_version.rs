use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId};
use dendro_ir::meta::{ColumnStats, StatsCatalog, TableStats};
use dendro_ir::payload::{choose_encoding_from_stats, ColumnEncoding};
use dendro_ir::session::Session;

fn plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(dendro_ir::exec_plan::SourceKind::Values));
    fragment.sources.push(source);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn stats_catalog_bumps_on_every_update() {
    let mut catalog = StatsCatalog::new();
    assert_eq!(catalog.version(), 0);
    let table = TableStats::new(100).with_ndv("id", 100);
    assert_eq!(catalog.upsert(1, table), 1);
    assert_eq!(catalog.upsert(1, TableStats::new(200)), 2);

    let removed = catalog.remove(1).expect("table stats");
    assert_eq!(removed.rows, 200);
    assert_eq!(catalog.version(), 3);
    assert!(catalog.is_empty());
    assert!(catalog.remove(1).is_none());
    assert_eq!(catalog.version(), 3, "removing nothing does not bump");
}

#[test]
fn plan_keys_include_the_stats_version() {
    let plan = plan();
    let first = Session::new("catalog-1", "main", 4);
    let second = Session::new("catalog-1", "main", 4).with_stats_version(7);
    let left = first.plan_key(&plan).unwrap();
    let right = second.plan_key(&plan).unwrap();
    assert!(!left.matches(&right), "stats version must separate keys");
    assert_eq!(right.stats_version, 7);
}

#[test]
fn changing_the_stats_version_drops_cached_plans() {
    let mut session = Session::new("catalog-1", "main", 4);
    session.cached(&plan()).unwrap();
    assert_eq!(session.cache().len(), 1);

    session.set_stats_version(3);
    assert_eq!(session.stats_version(), 3);
    assert!(session.cache().is_empty(), "stale plans are costed against old stats");

    session.cached(&plan()).unwrap();
    assert_eq!(session.cache().len(), 1);
    session.set_stats_version(3);
    assert_eq!(session.cache().len(), 1, "same version keeps the cache");
}

#[test]
fn encoding_choices_come_from_statistics() {
    let narrow = ColumnStats {
        min: 0,
        max: 200,
        buckets: Vec::new(),
    };
    assert_eq!(
        choose_encoding_from_stats(1000, 900, &narrow),
        ColumnEncoding::BitPacked,
        "min/max span is 8 bits"
    );

    let wide = ColumnStats {
        min: 0,
        max: 70_000,
        buckets: Vec::new(),
    };
    assert_eq!(
        choose_encoding_from_stats(1000, 900, &wide),
        ColumnEncoding::Plain
    );

    assert_eq!(
        choose_encoding_from_stats(1000, 10, &narrow),
        ColumnEncoding::Dictionary,
        "few distinct values"
    );

    let signed = ColumnStats {
        min: -100,
        max: 100,
        buckets: Vec::new(),
    };
    assert_eq!(signed.value_bits(), 8, "span, not absolute width");
    assert_eq!(
        choose_encoding_from_stats(1000, 900, &signed),
        ColumnEncoding::BitPacked
    );

    assert_eq!(
        choose_encoding_from_stats(0, 0, &narrow),
        ColumnEncoding::Plain
    );
}
