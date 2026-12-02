//! Row/columnar reference VM for a linear ExecutionPlan fragment.
//!
//! This is intentionally a reference interpreter, not the final Arrow engine:
//! Chunk stores typed Values column-by-column, and Filter/Project are delegated
//! to a Runtime so scalar programs can be plugged in without changing the VM
//! loop.  The bitcode program is decoded into an ExecutionPlan and executed
//! through the same path.
//!
//! The linear path supports Source -> Filter/Project/Limit -> Sink; the DAG
//! path adds joins and aggregates through Runtime hooks.

use std::collections::{BTreeMap, HashMap};

use crate::exec_plan::{
    ExecOp, ExecutionPlan, Fragment, FragmentId, Operator, OperatorId, SourceKind,
};
use crate::scalar::{ScalarProgram, Value};

pub type VmError = String;

#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    columns: Vec<Vec<Value>>,
    len: usize,
}

impl Chunk {
    pub fn new(columns: Vec<Vec<Value>>) -> Result<Self, VmError> {
        let len = columns.first().map_or(0, Vec::len);
        if columns.iter().any(|column| column.len() != len) {
            return Err("chunk: columns have different lengths".to_string());
        }
        Ok(Self { columns, len })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn column_count(&self) -> usize {
        self.columns.len()
    }

    pub fn column(&self, index: usize) -> Option<&[Value]> {
        self.columns.get(index).map(Vec::as_slice)
    }

    pub fn row(&self, index: usize) -> Option<Vec<Value>> {
        if index >= self.len {
            return None;
        }
        Some(
            self.columns
                .iter()
                .map(|column| column[index].clone())
                .collect(),
        )
    }

    pub fn filter_rows(&self, keep: &[bool]) -> Result<Self, VmError> {
        if keep.len() != self.len {
            return Err("chunk: filter mask length mismatch".to_string());
        }
        let columns = self
            .columns
            .iter()
            .map(|column| {
                column
                    .iter()
                    .zip(keep)
                    .filter_map(|(value, keep)| keep.then_some(value.clone()))
                    .collect()
            })
            .collect();
        Chunk::new(columns)
    }

    pub fn project(&self, indices: &[usize]) -> Result<Self, VmError> {
        let mut columns = Vec::with_capacity(indices.len());
        for index in indices {
            let column = self
                .columns
                .get(*index)
                .ok_or_else(|| format!("chunk: projection column {index} out of range"))?;
            columns.push(column.clone());
        }
        Chunk::new(columns)
    }

    pub fn limit(&self, limit: usize) -> Result<Self, VmError> {
        if limit >= self.len {
            return Ok(self.clone());
        }
        Chunk::new(
            self.columns
                .iter()
                .map(|column| column[..limit].to_vec())
                .collect(),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowControl {
    Continue,
    Stop,
}

pub trait ChunkSource {
    fn next(&mut self) -> Result<Option<Chunk>, VmError>;
}

pub trait Sink {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError>;
}

pub trait Runtime {
    fn open_source(&mut self, operator: &Operator) -> Result<Box<dyn ChunkSource>, VmError>;
    fn filter(&mut self, operator: &Operator, chunk: Chunk) -> Result<Chunk, VmError>;
    fn project(&mut self, operator: &Operator, chunk: Chunk) -> Result<Chunk, VmError>;

    fn join(
        &mut self,
        _operator: &Operator,
        _left: Vec<Chunk>,
        _right: Vec<Chunk>,
    ) -> Result<Vec<Chunk>, VmError> {
        Err("vm: runtime does not implement join".to_string())
    }

    fn aggregate(
        &mut self,
        _operator: &Operator,
        _input: Vec<Chunk>,
    ) -> Result<Vec<Chunk>, VmError> {
        Err("vm: runtime does not implement aggregate".to_string())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VmStats {
    pub batches: usize,
    pub rows: usize,
}

#[derive(Default)]
pub struct Vm {
    max_batches: Option<usize>,
}

impl Vm {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_max_batches(mut self, max_batches: usize) -> Self {
        self.max_batches = Some(max_batches);
        self
    }

    /// Execute one fragment of a plan.  The fragment must be a single linear
    /// chain ending in exactly one sink.
    pub fn execute(
        &self,
        plan: &ExecutionPlan,
        fragment_id: FragmentId,
        runtime: &mut dyn Runtime,
        sink: &mut dyn Sink,
    ) -> Result<VmStats, VmError> {
        plan.validate()?;
        let fragment = plan.fragment(fragment_id);
        if fragment.sinks.len() != 1 {
            return Err(format!(
                "vm: fragment {:?} must have exactly one sink",
                fragment_id
            ));
        }
        let mut chain = linear_chain(fragment, fragment.sinks[0])?;
        let _sink = chain
            .pop()
            .ok_or_else(|| "vm: empty operator chain".to_string())?;
        let source = chain
            .first()
            .ok_or_else(|| "vm: empty operator chain".to_string())?;
        let source_operator = fragment.operator(*source);
        if !matches!(source_operator.op, ExecOp::Source(_)) {
            return Err("vm: chain does not start at a Source".to_string());
        }
        let mut source = runtime.open_source(source_operator)?;
        let mut stats = VmStats::default();

        while let Some(chunk) = source.next()? {
            if let Some(max) = self.max_batches {
                if stats.batches >= max {
                    return Err(format!("vm: exceeded {max} batches"));
                }
            }
            stats.batches += 1;
            let mut current = chunk;
            for operator_id in chain.iter().skip(1) {
                let operator = fragment.operator(*operator_id);
                match &operator.op {
                    ExecOp::Filter | ExecOp::PolicyFilter(_) => {
                        if let ExecOp::PolicyFilter(policy) = operator.op {
                            if plan.policies.get(policy as usize).is_none() {
                                return Err(format!(
                                    "vm: missing policy {policy} on operator {:?}",
                                    operator.id
                                ));
                            }
                        }
                        let scalar = operator.scalars.first().copied().or_else(|| {
                            if let ExecOp::PolicyFilter(policy) = operator.op {
                                plan.policies
                                    .get(policy as usize)
                                    .and_then(|policy| policy.using_scalar)
                            } else {
                                None
                            }
                        });
                        current = if let Some(scalar) = scalar {
                            eval_filter(&plan.scalar_programs, scalar, &current)?
                        } else {
                            runtime.filter(operator, current)?
                        };
                    }
                    ExecOp::Project => {
                        current = if !operator.scalars.is_empty() {
                            eval_project(&plan.scalar_programs, &operator.scalars, &current)?
                        } else {
                            runtime.project(operator, current)?
                        };
                    }
                    ExecOp::Limit => {}
                    ExecOp::Sink(_) => {
                        return Err("vm: sink must be the last operator".to_string());
                    }
                    other => {
                        return Err(format!(
                            "vm: operator {:?} is not supported in the linear VM",
                            other
                        ));
                    }
                }
            }
            stats.rows += current.len();
            if sink.push(current)? == FlowControl::Stop {
                break;
            }
        }
        Ok(stats)
    }

    /// Execute a bitcode program: decode to ExecutionPlan, then run fragment 0.
    pub fn execute_bitcode(
        &self,
        program: &crate::bitcode::BitcodeProgram,
        runtime: &mut dyn Runtime,
        sink: &mut dyn Sink,
    ) -> Result<VmStats, VmError> {
        let plan = ExecutionPlan::from_bitcode(program)?;
        self.execute(&plan, FragmentId(0), runtime, sink)
    }
}

fn linear_chain(
    fragment: &crate::exec_plan::Fragment,
    sink: OperatorId,
) -> Result<Vec<OperatorId>, VmError> {
    let mut chain = Vec::new();
    let mut current = sink;
    loop {
        chain.push(current);
        let operator = fragment.operator(current);
        if matches!(operator.op, ExecOp::Sink(_)) && operator.inputs.len() != 1 {
            return Err("vm: sink must have exactly one input".to_string());
        }
        if matches!(operator.op, ExecOp::Source(_)) {
            break;
        }
        if operator.inputs.len() != 1 {
            return Err(format!(
                "vm: operator {:?} is not a linear single-input operator",
                operator.id
            ));
        }
        current = operator.inputs[0].operator;
    }
    chain.reverse();
    Ok(chain)
}

pub fn source_kind(operator: &Operator) -> Result<SourceKind, VmError> {
    match operator.op {
        ExecOp::Source(kind) => Ok(kind),
        _ => Err(format!("vm: operator {:?} is not a Source", operator.id)),
    }
}

fn eval_filter(programs: &[ScalarProgram], scalar: u32, chunk: &Chunk) -> Result<Chunk, VmError> {
    let program = programs
        .get(scalar as usize)
        .ok_or_else(|| format!("vm: missing scalar program {scalar}"))?;
    let mut keep = Vec::with_capacity(chunk.len());
    for index in 0..chunk.len() {
        let row = chunk
            .row(index)
            .ok_or_else(|| "vm: row out of range".to_string())?;
        let value = program.eval_row(&row, &[])?;
        keep.push(value.as_bool().unwrap_or(false));
    }
    chunk.filter_rows(&keep)
}

fn eval_project(
    programs: &[ScalarProgram],
    scalars: &[u32],
    chunk: &Chunk,
) -> Result<Chunk, VmError> {
    let mut columns: Vec<Vec<Value>> = Vec::with_capacity(scalars.len());
    for scalar in scalars {
        let program = programs
            .get(*scalar as usize)
            .ok_or_else(|| format!("vm: missing scalar program {scalar}"))?;
        let mut column = Vec::with_capacity(chunk.len());
        for index in 0..chunk.len() {
            let row = chunk
                .row(index)
                .ok_or_else(|| "vm: row out of range".to_string())?;
            column.push(program.eval_row(&row, &[])?);
        }
        columns.push(column);
    }
    Chunk::new(columns)
}

impl Vm {
    /// Execute a fragment as a DAG, materializing each operator output.  This is
    /// the reference path for multi-input operators; it is deliberately not
    /// streaming across joins yet.
    pub fn execute_dag(
        &self,
        plan: &ExecutionPlan,
        fragment_id: FragmentId,
        runtime: &mut dyn Runtime,
        sink: &mut dyn Sink,
    ) -> Result<VmStats, VmError> {
        plan.validate()?;
        let fragment = plan.fragment(fragment_id);
        if fragment.sinks.len() != 1 {
            return Err(format!(
                "vm: fragment {:?} must have exactly one sink",
                fragment_id
            ));
        }
        let mut cache = BTreeMap::new();
        let chunks = eval_operator(
            plan,
            fragment,
            fragment.sinks[0],
            runtime,
            &mut cache,
            self.max_batches,
        )?;
        let mut stats = VmStats::default();
        for chunk in chunks {
            stats.batches += 1;
            stats.rows += chunk.len();
            if sink.push(chunk)? == FlowControl::Stop {
                break;
            }
        }
        Ok(stats)
    }
}

fn eval_operator(
    plan: &ExecutionPlan,
    fragment: &Fragment,
    operator_id: OperatorId,
    runtime: &mut dyn Runtime,
    cache: &mut BTreeMap<OperatorId, Vec<Chunk>>,
    max_batches: Option<usize>,
) -> Result<Vec<Chunk>, VmError> {
    if let Some(chunks) = cache.get(&operator_id) {
        return Ok(chunks.clone());
    }
    let operator = fragment.operator(operator_id);
    let chunks = match &operator.op {
        ExecOp::Source(_) => {
            let mut source = runtime.open_source(operator)?;
            let mut chunks = Vec::new();
            while let Some(chunk) = source.next()? {
                if let Some(max) = max_batches {
                    if chunks.len() >= max {
                        return Err(format!("vm: exceeded {max} batches"));
                    }
                }
                chunks.push(chunk);
            }
            chunks
        }
        ExecOp::Sink(_) => {
            if operator.inputs.len() != 1 {
                return Err("vm: sink must have one input".to_string());
            }
            eval_operator(
                plan,
                fragment,
                operator.inputs[0].operator,
                runtime,
                cache,
                max_batches,
            )?
        }
        ExecOp::Filter | ExecOp::PolicyFilter(_) => {
            let input = single_input(plan, fragment, operator, runtime, cache, max_batches)?;
            let mut out = Vec::new();
            for chunk in input {
                let filtered = if let Some(scalar) = operator.scalars.first() {
                    eval_filter(&plan.scalar_programs, *scalar, &chunk)?
                } else {
                    runtime.filter(operator, chunk)?
                };
                out.push(filtered);
            }
            out
        }
        ExecOp::Project => {
            let input = single_input(plan, fragment, operator, runtime, cache, max_batches)?;
            let mut out = Vec::new();
            for chunk in input {
                out.push(if !operator.scalars.is_empty() {
                    eval_project(&plan.scalar_programs, &operator.scalars, &chunk)?
                } else {
                    runtime.project(operator, chunk)?
                });
            }
            out
        }
        ExecOp::Limit => single_input(plan, fragment, operator, runtime, cache, max_batches)?,
        ExecOp::Join(kind) => {
            if operator.inputs.len() != 2 {
                return Err("vm: join requires two inputs".to_string());
            }
            let left = eval_operator(
                plan,
                fragment,
                operator.inputs[0].operator,
                runtime,
                cache,
                max_batches,
            )?;
            let right = eval_operator(
                plan,
                fragment,
                operator.inputs[1].operator,
                runtime,
                cache,
                max_batches,
            )?;
            if *kind == crate::exec_plan::JoinKind::Hash {
                builtin_hash_join(operator, left, right)?
            } else {
                runtime.join(operator, left, right)?
            }
        }
        ExecOp::Aggregate { .. } => {
            let input = single_input(plan, fragment, operator, runtime, cache, max_batches)?;
            runtime.aggregate(operator, input)?
        }
        other => {
            return Err(format!(
                "vm: operator {:?} is not supported in the DAG VM",
                other
            ));
        }
    };
    cache.insert(operator_id, chunks.clone());
    Ok(chunks)
}

fn single_input(
    plan: &ExecutionPlan,
    fragment: &Fragment,
    operator: &Operator,
    runtime: &mut dyn Runtime,
    cache: &mut BTreeMap<OperatorId, Vec<Chunk>>,
    max_batches: Option<usize>,
) -> Result<Vec<Chunk>, VmError> {
    if operator.inputs.len() != 1 {
        return Err(format!(
            "vm: operator {:?} requires exactly one input",
            operator.id
        ));
    }
    eval_operator(
        plan,
        fragment,
        operator.inputs[0].operator,
        runtime,
        cache,
        max_batches,
    )
}

fn builtin_hash_join(
    operator: &Operator,
    left: Vec<Chunk>,
    right: Vec<Chunk>,
) -> Result<Vec<Chunk>, VmError> {
    let pairs = join_pairs(operator)?;
    let left_width = left.first().map_or(0, Chunk::column_count);
    let right_width = right.first().map_or(0, Chunk::column_count);
    let mut table: HashMap<String, Vec<Vec<Value>>> = HashMap::new();
    for chunk in &left {
        for index in 0..chunk.len() {
            let row = chunk
                .row(index)
                .ok_or_else(|| "vm: row out of range".to_string())?;
            let key = row_key(&row, pairs.iter().map(|(left, _)| *left))?;
            table.entry(key).or_default().push(row);
        }
    }
    let mut columns: Vec<Vec<Value>> = vec![Vec::new(); left_width + right_width];
    for chunk in &right {
        for index in 0..chunk.len() {
            let row = chunk
                .row(index)
                .ok_or_else(|| "vm: row out of range".to_string())?;
            let key = row_key(&row, pairs.iter().map(|(_, right)| *right))?;
            if let Some(matches) = table.get(&key) {
                for left_row in matches {
                    for column in 0..left_width {
                        columns[column].push(left_row[column].clone());
                    }
                    for column in 0..right_width {
                        columns[left_width + column].push(row[column].clone());
                    }
                }
            }
        }
    }
    Ok(vec![Chunk::new(columns)?])
}

fn join_pairs(operator: &Operator) -> Result<Vec<(usize, usize)>, VmError> {
    if operator.payload.is_empty() {
        return Ok(vec![(0, 0)]);
    }
    if !operator.payload.len().is_multiple_of(2) {
        return Err("vm: join payload must be left/right column pairs".to_string());
    }
    Ok(operator
        .payload
        .chunks(2)
        .map(|pair| (pair[0] as usize, pair[1] as usize))
        .collect())
}

fn row_key(row: &[Value], indices: impl Iterator<Item = usize>) -> Result<String, VmError> {
    let mut key = String::new();
    for index in indices {
        let value = row
            .get(index)
            .ok_or_else(|| format!("vm: join key column {index} out of range"))?;
        key.push_str(&format!("{value:?}"));
        key.push('|');
    }
    Ok(key)
}