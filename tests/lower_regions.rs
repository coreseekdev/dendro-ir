use std::collections::BTreeMap;

use dendro_ir::exec_plan::FragmentId;
use dendro_ir::lower::{lower, LowerError, LowerOptions};
use dendro_ir::model::{Attr, Module, Type};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{Chunk, ChunkSource, FlowControl, Runtime, Sink, Vm, VmError};

fn plan_type() -> Type {
    Type::Other("plan".to_string())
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
                Value::Int(2),
                Value::Int(3),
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
        .execute_dag(plan, FragmentId(0), &mut Rows, &mut sink)
        .expect("vm");
    sink.0
}

fn options() -> LowerOptions {
    LowerOptions {
        table_ids: BTreeMap::new(),
        columns: BTreeMap::new(),
        ..LowerOptions::default()
    }
}

#[test]
fn subquery_scan_is_inlined() {
    let mut module = Module::new();
    let (_func, entry) = module.add_function("q", vec![], plan_type());
    let (_values_op, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_scan_op, scan) = module.add_op(entry, "std.subquery_scan", vec![values[0]], vec![plan_type()], BTreeMap::new(), vec![]);
    module.add_op(entry, "std.return", vec![scan[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &options()).expect("lower subquery_scan");
    assert_eq!(run(&plan).len(), 3);
}

#[test]
fn cte_body_is_inlined() {
    let mut module = Module::new();
    let (func, entry) = module.add_function("q", vec![], plan_type());
    let body_region = module.add_region();
    let body_block = module.add_block(body_region, func, vec![]);
    let (_values_op, values) = module.add_op(body_block, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    module.add_op(body_block, "std.return", vec![values[0]], vec![], BTreeMap::new(), vec![]);

    let (_cte_op, cte) = module.add_op(
        entry,
        "std.cte",
        vec![],
        vec![plan_type()],
        BTreeMap::from([("name".to_string(), Attr::Str("c".to_string()))]),
        vec![body_region],
    );
    module.add_op(entry, "std.return", vec![cte[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &options()).expect("lower cte");
    assert_eq!(run(&plan).len(), 3);
}

#[test]
fn multiple_blocks_are_lowered_in_order() {
    let mut module = Module::new();
    let (func, entry) = module.add_function("q", vec![], plan_type());
    let (_values_op, values) = module.add_op(entry, "std.values", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let region = module.functions[0].body;
    let _second = module.add_block(region, func, vec![]);
    let second_block = module.blocks.last().unwrap().args.clone();
    let _ = second_block;
    let (_scan_op, scan) = module.add_op(
        entry,
        "std.subquery_scan",
        vec![values[0]],
        vec![plan_type()],
        BTreeMap::new(),
        vec![],
    );
    let block_id = module.regions[region.0 as usize].blocks[1];
    module.add_op(block_id, "std.return", vec![scan[0]], vec![], BTreeMap::new(), vec![]);

    let plan = lower(&module, &options()).expect("lower two blocks");
    assert_eq!(run(&plan).len(), 3);
}

#[test]
fn unsupported_op_inside_a_cte_reports_the_inner_op() {
    let mut module = Module::new();
    let (func, entry) = module.add_function("q", vec![], plan_type());
    let body_region = module.add_region();
    let body_block = module.add_block(body_region, func, vec![]);
    module.add_op(body_block, "std.iterative_scan", vec![], vec![plan_type()], BTreeMap::new(), vec![]);
    let (_cte_op, cte) = module.add_op(
        entry,
        "std.cte",
        vec![],
        vec![plan_type()],
        BTreeMap::from([("name".to_string(), Attr::Str("c".to_string()))]),
        vec![body_region],
    );
    module.add_op(entry, "std.return", vec![cte[0]], vec![], BTreeMap::new(), vec![]);

    let error = lower(&module, &options()).expect_err("inner op unsupported");
    assert!(matches!(error, LowerError::Unsupported { .. }), "{error}");
    assert!(error.to_string().contains("std.iterative_scan"), "{error}");
}
