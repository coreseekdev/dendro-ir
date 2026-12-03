//! H7: scalar expression lowering (between / in_list / like / case).

use std::collections::BTreeMap;

use dendro_ir::exec_plan::{ExecOp, FragmentId};
use dendro_ir::lower::{lower, LowerOptions};
use dendro_ir::model::{Attr, Module, Type};
use dendro_ir::scalar::{ScalarProgram, Value};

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
        columns: BTreeMap::from([(0u32, 0u32)]),
        ..LowerOptions::default()
    }
}

fn predicate_program(predicate: dendro_ir::model::ValueId, module: &mut Module, entry: dendro_ir::model::BlockId, values: dendro_ir::model::ValueId) -> ScalarProgram {
    let (_filter, filtered) = module.add_op(
        entry,
        "std.filter",
        vec![values, predicate],
        vec![plan_type()],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![filtered[0]], vec![], BTreeMap::new(), vec![]);
    let plan = lower(module, &options()).expect("lower filter");
    let filter = plan
        .fragment(FragmentId(0))
        .operators
        .iter()
        .find(|operator| matches!(operator.op, ExecOp::Filter))
        .expect("filter");
    plan.scalar_programs[filter.scalars[0] as usize].clone()
}

fn int_literal(module: &mut Module, entry: dendro_ir::model::BlockId, value: i64) -> dendro_ir::model::ValueId {
    let (_literal, literal) = module.add_op(
        entry,
        "std.literal",
        vec![],
        vec![Type::I64],
        attrs(&[
            ("kind", Attr::Str("int".to_string())),
            ("value", Attr::Str(value.to_string())),
        ]),
        vec![],
    );
    literal[0]
}

#[test]
fn between_expands_to_two_comparisons() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_values, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_field, field) = module.add_op(
        entry,
        "std.field",
        vec![values[0]],
        vec![Type::I64],
        attrs(&[("col_id", Attr::Int(0))]),
        vec![],
    );
    let low = int_literal(&mut module, entry, 1);
    let high = int_literal(&mut module, entry, 5);
    let (_between, between) = module.add_op(
        entry,
        "std.between",
        vec![field[0], low, high],
        vec![Type::Bool],
        BTreeMap::new(),
        vec![],
    );
    let program = predicate_program(between[0], &mut module, entry, values[0]);
    assert_eq!(program.eval_row(&[Value::Int(3)], &[]).unwrap(), Value::Bool(true));
    assert_eq!(program.eval_row(&[Value::Int(6)], &[]).unwrap(), Value::Bool(false));
}

#[test]
fn in_list_expands_to_or_chain() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_values, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_field, field) = module.add_op(
        entry,
        "std.field",
        vec![values[0]],
        vec![Type::I64],
        attrs(&[("col_id", Attr::Int(0))]),
        vec![],
    );
    let one = int_literal(&mut module, entry, 1);
    let two = int_literal(&mut module, entry, 2);
    let (_in_list, in_list) = module.add_op(
        entry,
        "std.in_list",
        vec![field[0], one, two],
        vec![Type::Bool],
        BTreeMap::new(),
        vec![],
    );
    let program = predicate_program(in_list[0], &mut module, entry, values[0]);
    assert_eq!(program.eval_row(&[Value::Int(2)], &[]).unwrap(), Value::Bool(true));
    assert_eq!(program.eval_row(&[Value::Int(3)], &[]).unwrap(), Value::Bool(false));
}

#[test]
fn like_uses_percent_and_underscore() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_values, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_field, field) = module.add_op(
        entry,
        "std.field",
        vec![values[0]],
        vec![Type::Text],
        attrs(&[("col_id", Attr::Int(0))]),
        vec![],
    );
    let (_pattern, pattern) = module.add_op(
        entry,
        "std.literal",
        vec![],
        vec![Type::Text],
        attrs(&[
            ("kind", Attr::Str("text".to_string())),
            ("value", Attr::Str("a%".to_string())),
        ]),
        vec![],
    );
    let (_like, like) = module.add_op(
        entry,
        "std.like",
        vec![field[0], pattern[0]],
        vec![Type::Bool],
        BTreeMap::new(),
        vec![],
    );
    let program = predicate_program(like[0], &mut module, entry, values[0]);
    assert_eq!(
        program.eval_row(&[Value::Text("alice".to_string())], &[]).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        program.eval_row(&[Value::Text("bob".to_string())], &[]).unwrap(),
        Value::Bool(false)
    );
    assert_eq!(
        program.eval_row(&[Value::Null], &[]).unwrap(),
        Value::Null
    );
}

fn bool_literal(module: &mut Module, entry: dendro_ir::model::BlockId, value: bool) -> dendro_ir::model::ValueId {
    let (_literal, literal) = module.add_op(
        entry,
        "std.literal",
        vec![],
        vec![Type::Bool],
        attrs(&[
            ("kind", Attr::Str("bool".to_string())),
            ("value", Attr::Str(value.to_string())),
        ]),
        vec![],
    );
    literal[0]
}

fn case_value(first: bool, second: bool) -> Value {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_values, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let c1 = bool_literal(&mut module, entry, first);
    let c2 = bool_literal(&mut module, entry, second);
    let ten = int_literal(&mut module, entry, 10);
    let twenty = int_literal(&mut module, entry, 20);
    let thirty = int_literal(&mut module, entry, 30);
    let (_case, case) = module.add_op(
        entry,
        "std.case",
        vec![c1, ten, c2, twenty, thirty],
        vec![Type::I64],
        attrs(&[("has_else", Attr::Bool(true))]),
        vec![],
    );
    let (_project, projected) = module.add_op(
        entry,
        "std.project",
        vec![values[0], case[0]],
        vec![plan_type()],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![projected[0]], vec![], BTreeMap::new(), vec![]);
    let plan = lower(&module, &options()).expect("lower case");
    let project = plan
        .fragment(FragmentId(0))
        .operators
        .iter()
        .find(|operator| matches!(operator.op, ExecOp::Project))
        .expect("project");
    let program = plan.scalar_programs[project.scalars[0] as usize].clone();
    program.eval_row(&[], &[]).expect("case value")
}

#[test]
fn case_becomes_nested_selects() {
    assert_eq!(case_value(true, false), Value::Int(10));
    assert_eq!(case_value(false, true), Value::Int(20));
    assert_eq!(case_value(false, false), Value::Int(30));
}

#[test]
fn function_call_lowers_and_evaluates_builtins() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_values, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_field, field) = module.add_op(
        entry,
        "std.field",
        vec![values[0]],
        vec![Type::Text],
        attrs(&[("col_id", Attr::Int(0))]),
        vec![],
    );
    let (_function, function) = module.add_op(
        entry,
        "std.function",
        vec![field[0]],
        vec![Type::Text],
        attrs(&[("name", Attr::Str("lower".to_string()))]),
        vec![],
    );
    let (_project, projected) = module.add_op(
        entry,
        "std.project",
        vec![values[0], function[0]],
        vec![plan_type()],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![projected[0]], vec![], BTreeMap::new(), vec![]);
    let plan = lower(&module, &options()).expect("lower function");
    let project = plan
        .fragment(FragmentId(0))
        .operators
        .iter()
        .find(|operator| matches!(operator.op, ExecOp::Project))
        .expect("project");
    let program = plan.scalar_programs[project.scalars[0] as usize].clone();
    assert_eq!(
        program.eval_row(&[Value::Text("ABC".to_string())], &[]).unwrap(),
        Value::Text("abc".to_string())
    );
}

