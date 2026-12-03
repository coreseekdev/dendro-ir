//! H8: std.function verification against a FunctionRegistry.

use std::collections::BTreeMap;

use dendro_ir::meta::{FunctionRegistry, FunctionSignature, SqlType};
use dendro_ir::model::{Attr, Module, Type};
use dendro_ir::verify::verify_with_functions;

fn text_type() -> Type {
    Type::Text
}

fn module_with(name: &str, args: usize, result: Type) -> Module {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], text_type());
    let (_values, values) =
        module.add_op(entry, "std.values", vec![], vec![Type::Other("plan".into())], BTreeMap::new(), vec![]);
    let (_field, field) = module.add_op(
        entry,
        "std.field",
        vec![values[0]],
        vec![Type::Text],
        BTreeMap::from([("col_id".to_string(), Attr::Int(0))]),
        vec![],
    );
    let operands = std::iter::repeat(field[0]).take(args).collect();
    let (_function, function) = module.add_op(
        entry,
        "std.function",
        operands,
        vec![result],
        BTreeMap::from([("name".to_string(), Attr::Str(name.to_string()))]),
        vec![],
    );
    module.add_op(entry, "std.return", vec![function[0]], vec![], BTreeMap::new(), vec![]);
    module
}

fn registry() -> FunctionRegistry {
    let mut registry = FunctionRegistry::new();
    registry.register(FunctionSignature {
        name: "lower".to_string(),
        args: vec![SqlType::Text { max: None, padded: false }],
        result: SqlType::Text { max: None, padded: false },
        volatile: false,
        pushdown: true,
    });
    registry
}

#[test]
fn known_function_passes_verification() {
    let module = module_with("lower", 1, text_type());
    verify_with_functions(&module, &registry()).expect("registered signature");
}

#[test]
fn unknown_function_and_bad_arity_are_rejected() {
    let module = module_with("missing", 1, text_type());
    let errors = verify_with_functions(&module, &registry()).expect_err("unknown function");
    assert!(
        errors.iter().any(|error| error.message.contains("unknown function")),
        "{errors:?}"
    );

    let module = module_with("lower", 2, text_type());
    let errors = verify_with_functions(&module, &registry()).expect_err("arity");
    assert!(
        errors.iter().any(|error| error.message.contains("takes 1")),
        "{errors:?}"
    );
}
