use dendro_ir::meta::{FunctionRegistry, FunctionSignature, SqlType};
use dendro_ir::observe::{ExecutionProfile, OperatorStats};

fn signature() -> FunctionSignature {
    FunctionSignature {
        name: "lower".to_string(),
        args: vec![SqlType::Text { max: None, padded: false }],
        result: SqlType::Text { max: None, padded: false },
        volatile: false,
        pushdown: true,
    }
}

#[test]
fn function_registry_tracks_signatures() {
    let mut registry = FunctionRegistry::new();
    assert!(registry.is_empty());
    registry.register(signature());
    let found = registry.lookup("lower").expect("registered");
    assert!(found.pushdown && !found.volatile);
    assert_eq!(registry.len(), 1);
    assert!(registry.lookup("missing").is_none());
}

#[test]
fn execution_profile_sums_operator_stats() {
    let mut profile = ExecutionProfile::default();
    profile.push(OperatorStats { fragment: 0, operator: 0, rows: 10, elapsed_us: 5, bytes: 100 });
    profile.push(OperatorStats { fragment: 0, operator: 1, rows: 3, elapsed_us: 7, bytes: 40 });
    assert_eq!(profile.total_rows(), 13);
    assert_eq!(profile.total_elapsed_us(), 12);
}
