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

#[test]
fn profile_bridges_vm_stats() {
    let stats = dendro_ir::vm::VmStats {
        batches: 2,
        rows: 7,
        elapsed_us: 11,
        operator_elapsed_us: Vec::new(),
    };
    let profile = ExecutionProfile::from_vm_stats(&stats);
    assert_eq!(profile.total_rows(), 7);
    assert_eq!(profile.total_elapsed_us(), 11);
}

#[test]
fn profile_renders_explain_analyze_lines_with_trace_ids() {
    let mut profile = ExecutionProfile {
        plan_hash: Some(0xabc),
        trace_id: Some("trace-1".to_string()),
        ..ExecutionProfile::default()
    };
    profile.push(OperatorStats { fragment: 0, operator: 1, rows: 4, elapsed_us: 9, bytes: 64 });
    let rendered = profile.render();
    assert!(rendered.contains("plan 0000000000000abc"), "{rendered}");
    assert!(rendered.contains("trace trace-1"), "{rendered}");
    assert!(
        rendered.contains("fragment 0 operator 1: rows=4 bytes=64 elapsed_us=9"),
        "{rendered}"
    );
}
