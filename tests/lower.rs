use std::collections::BTreeMap;

use dendro_ir::exec_plan::FragmentId;
use dendro_ir::lower::{lower, LowerError, LowerOptions};
use dendro_ir::model::{Attr, Module, Type};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{Chunk, ChunkSource, FlowControl, Runtime, Sink, Vm, VmError};

fn plan_type() -> Type {
    Type::Other("plan".to_string())
}

fn attrs(pairs: &[(&str, Attr)]) -> BTreeMap<String, Attr> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

fn lower_options() -> LowerOptions {
    LowerOptions {
        table_ids: BTreeMap::from([("orders".to_string(), 7)]),
        columns: BTreeMap::from([(0u32, 0u32)]),
        ..LowerOptions::default()
    }
}

/// scan -> filter(col > 5) -> project(col) -> return
fn filter_module() -> Module {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_scan_op, scan) = module.add_op(
        entry,
        "std.scan",
        vec![],
        vec![plan_type()],
        attrs(&[("table", Attr::Str("orders".to_string()))]),
        vec![],
    );
    let (_field_op, field) = module.add_op(
        entry,
        "std.field",
        vec![scan[0]],
        vec![Type::I64],
        attrs(&[("col_id", Attr::Int(0))]),
        vec![],
    );
    let (_literal_op, literal) = module.add_op(
        entry,
        "std.literal",
        vec![],
        vec![Type::I64],
        attrs(&[
            ("kind", Attr::Str("int".to_string())),
            ("value", Attr::Str("5".to_string())),
        ]),
        vec![],
    );
    let (_compare_op, compare) = module.add_op(
        entry,
        "std.compare",
        vec![field[0], literal[0]],
        vec![Type::Bool],
        attrs(&[("op", Attr::Str(">".to_string()))]),
        vec![],
    );
    let (_filter_op, filtered) = module.add_op(
        entry,
        "std.filter",
        vec![scan[0], compare[0]],
        vec![plan_type()],
        BTreeMap::new(),
        vec![],
    );
    let (_project_op, projected) = module.add_op(
        entry,
        "std.project",
        vec![filtered[0], field[0]],
        vec![plan_type()],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(
        entry,
        "std.return",
        vec![projected[0]],
        vec![],
        BTreeMap::new(),
        vec![],
    );
    module
}

struct Fixed {
    chunks: Vec<Chunk>,
    next: usize,
}

impl ChunkSource for Fixed {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        let chunk = self.chunks.get(self.next).cloned();
        self.next += 1;
        Ok(chunk)
    }
}

struct Rows;

impl Runtime for Rows {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(Fixed {
            chunks: vec![Chunk::new(vec![vec![
                Value::Int(1),
                Value::Int(9),
                Value::Null,
            ]])
            .unwrap()],
            next: 0,
        }))
    }

    fn filter(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Collect(Vec<Value>);

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        for index in 0..chunk.len() {
            self.0.push(chunk.row(index).unwrap()[0].clone());
        }
        Ok(FlowControl::Continue)
    }
}

fn run(plan: &dendro_ir::exec_plan::ExecutionPlan) -> Vec<Value> {
    let mut sink = Collect::default();
    Vm::new()
        .execute(plan, FragmentId(0), &mut Rows, &mut sink)
        .expect("vm");
    sink.0
}


fn run_dag(plan: &dendro_ir::exec_plan::ExecutionPlan) -> Vec<Value> {
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(plan, FragmentId(0), &mut Rows, &mut sink)
        .expect("vm dag");
    sink.0
}

#[test]
fn lowers_scan_filter_project_end_to_end() {
    let plan = lower(&filter_module(), &lower_options()).expect("lower");
    assert_eq!(plan.fragments.len(), 1);
    assert!(matches!(
        plan.fragment(FragmentId(0)).operators[0].op,
        dendro_ir::exec_plan::ExecOp::Source(_)
    ));
    assert_eq!(run(&plan), vec![Value::Int(9)]);
}

#[test]
fn lowered_plan_survives_bitcode_roundtrip() {
    let plan = lower(&filter_module(), &lower_options()).expect("lower");
    let program = plan.to_bitcode().expect("bitcode");
    let bytes = dendro_ir::bitcode::encode(&program).expect("encode");
    let decoded = dendro_ir::bitcode::decode(&bytes).expect("decode");
    let restored = dendro_ir::exec_plan::ExecutionPlan::from_bitcode(&decoded).expect("plan");
    assert_eq!(run(&restored), vec![Value::Int(9)]);
}

#[test]
fn unsupported_operator_reports_its_name() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_iterative, _values) = module.add_op(
        entry,
        "std.iterative_scan",
        vec![],
        vec![plan_type()],
        BTreeMap::new(),
        vec![],
    );
    let error = lower(&module, &lower_options()).expect_err("iterative scan is not lowered");
    assert!(matches!(error, LowerError::Unsupported { .. }), "{error}");
    assert!(error.to_string().contains("std.iterative_scan"), "{error}");
}

#[test]
fn unmapped_column_is_reported() {
    let module = filter_module();
    let mut options = lower_options();
    options.columns.clear();
    let error = lower(&module, &options).expect_err("column is not mapped");
    assert!(matches!(error, LowerError::UnknownColumn { .. }), "{error}");
}
#[test]
fn setop_is_lowered() {
    use dendro_ir::model::Attr;

    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_left_op, left) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_right_op, right) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_setop, setop) = module.add_op(
        entry,
        "std.setop",
        vec![left[0], right[0]],
        vec![plan_type()],
        attrs(&[
            ("kind", Attr::Str("union".to_string())),
            ("all", Attr::Bool(true)),
        ]),
        vec![],
    );
    module.add_op(entry, "std.return", vec![setop[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &lower_options()).expect("lower setop");
    // Both sources yield the same three rows, so UNION ALL returns six.
    assert_eq!(run_dag(&plan).len(), 6);
}

