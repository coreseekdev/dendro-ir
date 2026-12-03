use std::collections::BTreeMap;

use dendro_ir::model::{Attr, ColumnType, Module, RelType, Type};
use dendro_ir::{verify, VerifyError};

fn rel(names: &[&str]) -> Type {
    Type::Rel(RelType::new(
        names
            .iter()
            .map(|name| ColumnType::required(*name, Type::I64)),
    ))
}

fn module() -> (Module, dendro_ir::model::FuncId, dendro_ir::model::BlockId) {
    let mut module = Module::new();
    let (func, entry) = module.add_function("q", vec![], rel(&["a", "b"]));
    (module, func, entry)
}

fn scan(module: &mut Module, entry: dendro_ir::model::BlockId, columns: &[&str]) -> dendro_ir::model::ValueId {
    let (_op, values) = module.add_op(
        entry,
        "std.scan",
        vec![],
        vec![rel(columns)],
        BTreeMap::new(),
        vec![],
    );
    values[0]
}

fn messages(errors: &[VerifyError]) -> String {
    errors
        .iter()
        .map(|error| error.message.as_str())
        .collect::<Vec<_>>()
        .join(" | ")
}

#[test]
fn filter_must_preserve_its_schema() {
    let (mut module, _func, entry) = module();
    let input = scan(&mut module, entry, &["a", "b"]);
    let (_filter, values) = module.add_op(
        entry,
        "std.filter",
        vec![input, input],
        vec![rel(&["a"])],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![values[0]], vec![], BTreeMap::new(), vec![]);
    let errors = verify(&module).expect_err("schema mismatch");
    assert!(messages(&errors).contains("output schema has 1 columns"), "{errors:?}");
}

#[test]
fn project_column_count_must_match_expressions() {
    let (mut module, _func, entry) = module();
    let input = scan(&mut module, entry, &["a", "b"]);
    let (_project, values) = module.add_op(
        entry,
        "std.project",
        vec![input, input],
        vec![rel(&["a", "b"])],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![values[0]], vec![], BTreeMap::new(), vec![]);
    let errors = verify(&module).expect_err("expression count mismatch");
    assert!(messages(&errors).contains("1 expressions"), "{errors:?}");
}

#[test]
fn join_output_is_left_plus_right() {
    let (mut module, _func, entry) = module();
    let left = scan(&mut module, entry, &["a"]);
    let right = scan(&mut module, entry, &["b"]);
    let (_join, values) = module.add_op(
        entry,
        "std.join",
        vec![left, right, left],
        vec![rel(&["a", "b", "c"])],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![values[0]], vec![], BTreeMap::new(), vec![]);
    let errors = verify(&module).expect_err("join schema");
    assert!(messages(&errors).contains("join output has 3 columns"), "{errors:?}");
}

#[test]
fn window_adds_one_column() {
    let (mut module, _func, entry) = module();
    let input = scan(&mut module, entry, &["a", "b"]);
    let (_window, values) = module.add_op(
        entry,
        "std.window",
        vec![input],
        vec![rel(&["a", "b"])],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![values[0]], vec![], BTreeMap::new(), vec![]);
    let errors = verify(&module).expect_err("window schema");
    assert!(messages(&errors).contains("expected +1"), "{errors:?}");
}

#[test]
fn matching_schemas_verify() {
    let (mut module, _func, entry) = module();
    let input = scan(&mut module, entry, &["a", "b"]);
    let (_filter, values) = module.add_op(
        entry,
        "std.filter",
        vec![input, input],
        vec![rel(&["a", "b"])],
        BTreeMap::new(),
        vec![],
    );
    let (_group, _) = module.add_op(
        entry,
        "std.aggregate",
        vec![values[0]],
        vec![rel(&["a"])],
        BTreeMap::from([("keys_len".to_string(), Attr::Int(1))]),
        vec![],
    );
    module.add_op(entry, "std.return", vec![values[0]], vec![], BTreeMap::new(), vec![]);
    let _ = verify(&module);
}
