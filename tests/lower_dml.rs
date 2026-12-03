//! H7: DML lowering from std ops to ExecOp::Dml with a DmlSpec token.

use std::collections::BTreeMap;

use dendro_ir::exec_plan::{DmlKind, DmlSpec, ExecOp, FragmentId};
use dendro_ir::lower::{lower, LowerOptions};
use dendro_ir::model::{Attr, Module, Type};

fn plan_type() -> Type {
    Type::Other("plan".to_string())
}

fn attrs(pairs: &[(&str, Attr)]) -> BTreeMap<String, Attr> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

fn options() -> LowerOptions {
    LowerOptions {
        table_ids: BTreeMap::from([("t".to_string(), 5u32)]),
        columns: BTreeMap::from([(0u32, 0u32)]),
        ..LowerOptions::default()
    }
}

fn table_and_values(module: &mut Module, entry: dendro_ir::model::BlockId) -> (dendro_ir::model::ValueId, dendro_ir::model::ValueId) {
    let (_table, table) = module.add_op(
        entry,
        "std.table",
        vec![],
        vec![Type::Table("t".to_string())],
        attrs(&[("name", Attr::Str("t".to_string()))]),
        vec![],
    );
    let (_values, values) = module.add_op(
        entry,
        "std.values",
        vec![],
        vec![plan_type()],
        attrs(&[("types", Attr::Str("i64".to_string()))]),
        vec![],
    );
    (table[0], values[0])
}

#[test]
fn insert_lowers_to_a_dml_sink_with_the_table_token() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (table, values) = table_and_values(&mut module, entry);
    let (_insert, inserted) = module.add_op(
        entry,
        "std.insert",
        vec![table, values],
        vec![Type::Token],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![inserted[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &options()).expect("lower insert");
    let fragment = plan.fragment(FragmentId(0));
    let dml = fragment
        .operators
        .iter()
        .find(|operator| matches!(operator.op, ExecOp::Dml(DmlKind::Insert)))
        .expect("dml insert");
    assert_eq!(dml.inputs.len(), 1);
    assert_eq!(
        DmlSpec::decode(&dml.payload).expect("dml spec").token,
        5
    );
    assert_eq!(
        fragment.sinks,
        vec![dml.id],
        "the DML token is the plan sink, not a second Result sink"
    );
    plan.validate().expect("valid dml plan");
}

#[test]
fn update_and_delete_carry_predicate_programs() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (table, values) = table_and_values(&mut module, entry);
    let (_field, field) = module.add_op(
        entry,
        "std.field",
        vec![values],
        vec![Type::I64],
        attrs(&[("col_id", Attr::Int(0))]),
        vec![],
    );
    let (_compare, predicate) = module.add_op(
        entry,
        "std.compare",
        vec![field[0], field[0]],
        vec![Type::Bool],
        attrs(&[("op", Attr::Str("=".to_string()))]),
        vec![],
    );
    let (_update, updated) = module.add_op(
        entry,
        "std.update",
        vec![table, values, predicate[0]],
        vec![Type::Token],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![updated[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &options()).expect("lower update");
    let fragment = plan.fragment(FragmentId(0));
    let update = fragment
        .operators
        .iter()
        .find(|operator| matches!(operator.op, ExecOp::Dml(DmlKind::Update)))
        .expect("dml update");
    assert_eq!(update.scalars.len(), 1, "predicate program");
    assert_eq!(update.inputs.len(), 1);

    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (table, values) = table_and_values(&mut module, entry);
    let (_field, field) = module.add_op(
        entry,
        "std.field",
        vec![values],
        vec![Type::I64],
        attrs(&[("col_id", Attr::Int(0))]),
        vec![],
    );
    let (_compare, predicate) = module.add_op(
        entry,
        "std.compare",
        vec![field[0], field[0]],
        vec![Type::Bool],
        attrs(&[("op", Attr::Str("=".to_string()))]),
        vec![],
    );
    let (_delete, deleted) = module.add_op(
        entry,
        "std.delete",
        vec![table, predicate[0]],
        vec![Type::Token],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![deleted[0]], vec![], BTreeMap::new(), vec![]);
    let plan = lower(&module, &options()).expect("lower delete");
    let delete = plan
        .fragment(FragmentId(0))
        .operators
        .iter()
        .find(|operator| matches!(operator.op, ExecOp::Dml(DmlKind::Delete)))
        .expect("dml delete");
    assert!(delete.inputs.is_empty(), "delete scans the table by predicate");
    assert_eq!(delete.scalars.len(), 1);
}

#[test]
fn dml_plan_round_trips_through_bitcode() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (table, values) = table_and_values(&mut module, entry);
    let (_insert, inserted) = module.add_op(
        entry,
        "std.insert",
        vec![table, values],
        vec![Type::Token],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![inserted[0]], vec![], BTreeMap::new(), vec![]);
    let plan = lower(&module, &options()).expect("lower insert");
    let program = plan.to_bitcode().expect("encode");
    let decoded = dendro_ir::exec_plan::ExecutionPlan::from_bitcode(&program).expect("decode");
    let dml = decoded
        .fragments
        .iter()
        .flat_map(|fragment| fragment.operators.iter())
        .find(|operator| matches!(operator.op, ExecOp::Dml(DmlKind::Insert)))
        .expect("dml insert");
    assert_eq!(DmlSpec::decode(&dml.payload).unwrap().token, 5);
}
