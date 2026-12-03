use std::collections::BTreeMap;

use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, FragmentId};
use dendro_ir::lower::{lower, LowerOptions};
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

fn options() -> LowerOptions {
    LowerOptions {
        table_ids: BTreeMap::new(),
        columns: BTreeMap::from([(0u32, 0u32), (1u32, 1u32)]),
    }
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

struct Rows(Vec<Chunk>);

impl Runtime for Rows {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(Fixed {
            chunks: self.0.clone(),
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
struct Collect(Vec<Vec<Value>>);

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        for index in 0..chunk.len() {
            self.0.push(chunk.row(index).unwrap());
        }
        Ok(FlowControl::Continue)
    }
}

fn run(plan: &ExecutionPlan, chunks: Vec<Chunk>) -> Vec<Vec<Value>> {
    let mut runtime = Rows(chunks);
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(plan, FragmentId(0), &mut runtime, &mut sink)
        .expect("vm");
    sink.0
}

fn int_chunk(values: Vec<i64>) -> Chunk {
    Chunk::new(vec![values.into_iter().map(Value::Int).collect()]).unwrap()
}

fn values_and_field(
    entry: dendro_ir::model::BlockId,
    module: &mut Module,
) -> (dendro_ir::model::ValueId, dendro_ir::model::ValueId) {
    let (_values_op, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_field_op, field) = module.add_op(
        entry,
        "std.field",
        vec![values[0]],
        vec![Type::I64],
        attrs(&[("col_id", Attr::Int(0))]),
        vec![],
    );
    (values[0], field[0])
}

#[test]
fn limit_payload_slices_stream() {
    let mut fragment = dendro_ir::exec_plan::Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(dendro_ir::exec_plan::SourceKind::Values));
    let limit = fragment.add_operator(ExecOp::Limit);
    fragment.operator_mut(limit).inputs = vec![dendro_ir::exec_plan::PortRef::new(source, 0)];
    fragment.operator_mut(limit).payload = vec![2, 1];
    let sink = fragment.add_operator(ExecOp::Sink(dendro_ir::exec_plan::SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![dendro_ir::exec_plan::PortRef::new(limit, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);

    let rows = run(&plan, vec![int_chunk(vec![1, 2, 3, 4])]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][0], Value::Int(2));
    assert_eq!(rows[1][0], Value::Int(3));
}

#[test]
fn limit_lowering_writes_limit_and_offset() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_values_op, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_limit_op, limit) = module.add_op(
        entry,
        "std.limit",
        vec![values[0]],
        vec![plan_type()],
        attrs(&[("limit", Attr::Int(2)), ("offset", Attr::Int(1))]),
        vec![],
    );
    module.add_op(entry, "std.return", vec![limit[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &options()).expect("lower limit");
    let rows = run(&plan, vec![int_chunk(vec![1, 2, 3, 4])]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][0], Value::Int(2));
}

#[test]
fn aggregate_lowering_includes_count_star() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (values, field) = values_and_field(entry, &mut module);
    let (_agg_op, aggregate) = module.add_op(
        entry,
        "std.aggregate",
        vec![values, field],
        vec![plan_type()],
        attrs(&[("keys_len", Attr::Int(1)), ("aggs", Attr::Str("count:*".to_string()))]),
        vec![],
    );
    module.add_op(entry, "std.return", vec![aggregate[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &options()).expect("lower aggregate");
    let rows = run(&plan, vec![int_chunk(vec![1, 1, 2])]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][0], Value::Int(1));
    assert_eq!(rows[0][1], Value::Int(2));
    assert_eq!(rows[1][0], Value::Int(2));
    assert_eq!(rows[1][1], Value::Int(1));
}

#[test]
fn window_lowering_builds_partition_and_order() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (values, first) = values_and_field(entry, &mut module);
    let (_second_op, second) = module.add_op(
        entry,
        "std.field",
        vec![first],
        vec![Type::I64],
        attrs(&[("col_id", Attr::Int(1))]),
        vec![],
    );
    let (_window_op, window) = module.add_op(
        entry,
        "std.window",
        vec![values, first, second[0]],
        vec![plan_type()],
        attrs(&[
            ("partition", Attr::Str("0".to_string())),
            ("order", Attr::Str("1:desc".to_string())),
            ("func", Attr::Str("row_number".to_string())),
        ]),
        vec![],
    );
    module.add_op(entry, "std.return", vec![window[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &options()).expect("lower window");
    let chunk = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(1)],
        vec![Value::Int(10), Value::Int(20)],
    ])
    .unwrap();
    let rows = run(&plan, vec![chunk]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][1], Value::Int(20), "descending order first");
    assert_eq!(rows[0][2], Value::Int(1));
    assert_eq!(rows[1][2], Value::Int(2));
}

#[test]
fn multi_key_join_lowering_collects_both_pairs() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_left_op, left) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_right_op, right) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_f0, f0) = module.add_op(entry, "std.field", vec![left[0]], vec![Type::I64], attrs(&[("col_id", Attr::Int(0))]), vec![]);
    let (_f1, f1) = module.add_op(entry, "std.field", vec![right[0]], vec![Type::I64], attrs(&[("col_id", Attr::Int(0))]), vec![]);
    let (_f2, f2) = module.add_op(entry, "std.field", vec![left[0]], vec![Type::I64], attrs(&[("col_id", Attr::Int(1))]), vec![]);
    let (_f3, f3) = module.add_op(entry, "std.field", vec![right[0]], vec![Type::I64], attrs(&[("col_id", Attr::Int(1))]), vec![]);
    let (_c0, c0) = module.add_op(entry, "std.compare", vec![f0[0], f1[0]], vec![Type::Bool], attrs(&[("op", Attr::Str("=".to_string()))]), vec![]);
    let (_c1, c1) = module.add_op(entry, "std.compare", vec![f2[0], f3[0]], vec![Type::Bool], attrs(&[("op", Attr::Str("=".to_string()))]), vec![]);
    let (_and, both) = module.add_op(entry, "std.logic", vec![c0[0], c1[0]], vec![Type::Bool], attrs(&[("op", Attr::Str("AND".to_string()))]), vec![]);
    let (_join, join) = module.add_op(entry, "std.join", vec![left[0], right[0], both[0]], vec![plan_type()], BTreeMap::new(), vec![]);
    module.add_op(entry, "std.return", vec![join[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &options()).expect("lower multi-key join");
    let payload = &plan.fragment(FragmentId(0)).operators[2].payload;
    assert_eq!(payload.len(), 4, "two column pairs");
}
#[test]
fn limit_without_a_value_is_an_error() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_values_op, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_limit_op, limit) = module.add_op(
        entry,
        "std.limit",
        vec![values[0]],
        vec![plan_type()],
        BTreeMap::new(),
        vec![],
    );
    module.add_op(entry, "std.return", vec![limit[0]], vec![], BTreeMap::new(), vec![]);

    let error = lower(&module, &options()).expect_err("limit needs a value");
    assert!(error.to_string().contains("limit"), "{error}");
}

