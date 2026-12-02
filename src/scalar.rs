//! Scalar program: step list + row evaluator.
//!
//! This is the reference evaluator for the operator VM.  It is deliberately
//! small: column/const/param loads, comparison, arithmetic, boolean NOT,
//! conditional jump and return.  The bitcode encoding will reuse these steps.

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ScalarStep {
    Column(u32),
    Const(Value),
    Param(u16),
    Compare(CompareOp),
    Arith(ArithOp),
    Not,
    JumpIfNotTrue(u32),
    Return,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScalarProgram {
    pub steps: Vec<ScalarStep>,
    pub param_slots: Vec<u16>,
}

impl ScalarProgram {
    pub fn new(steps: Vec<ScalarStep>) -> Self {
        Self {
            steps,
            param_slots: Vec::new(),
        }
    }

    pub fn with_param_slots(mut self, slots: Vec<u16>) -> Self {
        self.param_slots = slots;
        self
    }

    pub fn eval_row(&self, row: &[Value], params: &[Value]) -> Result<Value, String> {
        let mut stack: Vec<Value> = Vec::new();
        let mut pc = 0usize;
        while pc < self.steps.len() {
            match &self.steps[pc] {
                ScalarStep::Column(index) => {
                    let value = row
                        .get(*index as usize)
                        .ok_or_else(|| format!("scalar: column {index} out of range"))?;
                    stack.push(value.clone());
                    pc += 1;
                }
                ScalarStep::Const(value) => {
                    stack.push(value.clone());
                    pc += 1;
                }
                ScalarStep::Param(slot) => {
                    let value = params
                        .get(*slot as usize)
                        .ok_or_else(|| format!("scalar: param {slot} out of range"))?;
                    stack.push(value.clone());
                    pc += 1;
                }
                ScalarStep::Compare(op) => {
                    let rhs = pop(&mut stack)?;
                    let lhs = pop(&mut stack)?;
                    stack.push(compare(*op, &lhs, &rhs));
                    pc += 1;
                }
                ScalarStep::Arith(op) => {
                    let rhs = pop(&mut stack)?;
                    let lhs = pop(&mut stack)?;
                    stack.push(arith(*op, &lhs, &rhs)?);
                    pc += 1;
                }
                ScalarStep::Not => {
                    let value = pop(&mut stack)?;
                    let result = match value {
                        Value::Null => Value::Null,
                        Value::Bool(value) => Value::Bool(!value),
                        other => return Err(format!("scalar: NOT on {other:?}")),
                    };
                    stack.push(result);
                    pc += 1;
                }
                ScalarStep::JumpIfNotTrue(target) => {
                    let value = pop(&mut stack)?;
                    let truth = value.as_bool().unwrap_or(false);
                    if !truth {
                        pc = *target as usize;
                    } else {
                        pc += 1;
                    }
                }
                ScalarStep::Return => {
                    return Ok(stack.pop().unwrap_or(Value::Null));
                }
            }
        }
        Ok(stack.pop().unwrap_or(Value::Null))
    }
}

fn pop(stack: &mut Vec<Value>) -> Result<Value, String> {
    stack
        .pop()
        .ok_or_else(|| "scalar: stack underflow".to_string())
}

fn compare(op: CompareOp, lhs: &Value, rhs: &Value) -> Value {
    if lhs.is_null() || rhs.is_null() {
        return Value::Null;
    }
    let result = match (lhs, rhs) {
        (Value::Int(left), Value::Int(right)) => match op {
            CompareOp::Eq => left == right,
            CompareOp::Ne => left != right,
            CompareOp::Lt => left < right,
            CompareOp::Le => left <= right,
            CompareOp::Gt => left > right,
            CompareOp::Ge => left >= right,
        },
        (Value::Float(left), Value::Float(right)) => match op {
            CompareOp::Eq => left == right,
            CompareOp::Ne => left != right,
            CompareOp::Lt => left < right,
            CompareOp::Le => left <= right,
            CompareOp::Gt => left > right,
            CompareOp::Ge => left >= right,
        },
        (Value::Text(left), Value::Text(right)) => match op {
            CompareOp::Eq => left == right,
            CompareOp::Ne => left != right,
            CompareOp::Lt => left < right,
            CompareOp::Le => left <= right,
            CompareOp::Gt => left > right,
            CompareOp::Ge => left >= right,
        },
        _ => return Value::Null,
    };
    Value::Bool(result)
}

fn arith(op: ArithOp, lhs: &Value, rhs: &Value) -> Result<Value, String> {
    if lhs.is_null() || rhs.is_null() {
        return Ok(Value::Null);
    }
    match (lhs, rhs) {
        (Value::Int(left), Value::Int(right)) => {
            let value = match op {
                ArithOp::Add => left + right,
                ArithOp::Sub => left - right,
                ArithOp::Mul => left * right,
                ArithOp::Div => {
                    if *right == 0 {
                        return Err("scalar: division by zero".to_string());
                    }
                    left / right
                }
                ArithOp::Mod => {
                    if *right == 0 {
                        return Err("scalar: modulo by zero".to_string());
                    }
                    left % right
                }
            };
            Ok(Value::Int(value))
        }
        (Value::Float(left), Value::Float(right)) => {
            let value = match op {
                ArithOp::Add => left + right,
                ArithOp::Sub => left - right,
                ArithOp::Mul => left * right,
                ArithOp::Div => left / right,
                ArithOp::Mod => left % right,
            };
            Ok(Value::Float(value))
        }
        _ => Err(format!("scalar: arithmetic on {lhs:?} and {rhs:?}")),
    }
}
