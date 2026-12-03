//! `std.cte` uses the region form: the body is a region, not an operand.

use std::collections::BTreeMap;

use dendro_ir::{verify, Module, Type};

fn plan() -> Type {
    Type::Other("plan".to_string())
}

fn cte_module(operands: usize) -> Module {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("f", vec![], plan());

    // The CTE body: a region with one block that yields a plan.
    let body = module.add_region();
    let body_block = module.add_block(body, _func, vec![]);
    let (_values_op, values) = module.add_op(
        body_block,
        "std.values",
        vec![],
        vec![plan()],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(
        body_block,
        "std.return",
        vec![values[0]],
        vec![],
        BTreeMap::new(),
        vec![],
    );

    let inputs: Vec<_> = if operands == 0 {
        Vec::new()
    } else {
        let (_op, extra) = module.add_op(
            entry,
            "std.values",
            vec![],
            vec![plan()],
            BTreeMap::new(),
            vec![],
        );
        vec![extra[0]; operands]
    };
    let (_cte, results) = module.add_op(
        entry,
        "std.cte",
        inputs,
        vec![plan()],
        BTreeMap::new(),
        vec![body],
    );
    module.add_op(
        entry,
        "std.return",
        vec![results[0]],
        vec![],
        BTreeMap::new(),
        vec![],
    );
    module
}

#[test]
fn cte_with_a_body_region_verifies() {
    let module = cte_module(0);
    verify(&module).expect("region-form cte must verify");
}

#[test]
fn cte_with_operands_is_rejected() {
    let module = cte_module(1);
    let errors = verify(&module).expect_err("operand-form cte must be rejected");
    assert!(
        errors
            .iter()
            .any(|error| error.message.contains("std.cte") && error.message.contains("operands")),
        "unexpected errors: {errors:?}"
    );
}
