//! Arrow-backed chunk boundary.
//!
//! The reference VM uses binary::Chunk (Vec<Vec<Value>>) for correctness.  This
//! module is the transition point to the production Arrow path: convert a
//! reference chunk to a RecordBatch and back, with an optional selection vector.
//! It deliberately does not change the VM yet; that follows once operators are
//! vectorized.

use std::sync::Arc;

use arrow_array::{
    Array, ArrayRef, BooleanArray, Float64Array, Int64Array, NullArray, RecordBatch, StringArray,
};
use arrow_schema::{DataType, Field, Schema};

use crate::scalar::Value;
use crate::vm::Chunk;

#[derive(Clone, Debug)]
pub struct ArrowChunk {
    batch: RecordBatch,
    selection: Option<Vec<u32>>,
}

impl ArrowChunk {
    pub fn new(batch: RecordBatch, selection: Option<Vec<u32>>) -> Result<Self, String> {
        if let Some(selection) = &selection {
            if selection
                .iter()
                .any(|index| *index as usize >= batch.num_rows())
            {
                return Err("arrow chunk: selection out of range".to_string());
            }
        }
        Ok(Self { batch, selection })
    }

    pub fn from_value_chunk(chunk: &Chunk) -> Result<Self, String> {
        let mut fields = Vec::with_capacity(chunk.column_count());
        let mut arrays: Vec<ArrayRef> = Vec::with_capacity(chunk.column_count());
        for index in 0..chunk.column_count() {
            let column = chunk
                .column(index)
                .ok_or_else(|| format!("arrow chunk: missing column {index}"))?;
            let ty = infer_type(column)?;
            fields.push(Field::new(format!("c{index}"), ty.clone(), true));
            arrays.push(to_array(column, ty)?);
        }
        let schema = Arc::new(Schema::new(fields));
        let batch = RecordBatch::try_new(schema, arrays)
            .map_err(|error| format!("arrow chunk: {error}"))?;
        Ok(Self {
            batch,
            selection: None,
        })
    }

    pub fn batch(&self) -> &RecordBatch {
        &self.batch
    }

    pub fn selection(&self) -> Option<&[u32]> {
        self.selection.as_deref()
    }

    pub fn len(&self) -> usize {
        self.selection
            .as_ref()
            .map_or(self.batch.num_rows(), Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn to_value_chunk(&self) -> Result<Chunk, String> {
        let indices: Vec<usize> = match &self.selection {
            Some(selection) => selection.iter().map(|index| *index as usize).collect(),
            None => (0..self.batch.num_rows()).collect(),
        };
        let mut columns = Vec::with_capacity(self.batch.num_columns());
        for (column_index, array) in self.batch.columns().iter().enumerate() {
            columns.push(
                column_to_values(array, &indices)
                    .map_err(|error| format!("arrow chunk: column {column_index}: {error}"))?,
            );
        }
        Chunk::new(columns)
    }
}

fn infer_type(column: &[Value]) -> Result<DataType, String> {
    let mut ty: Option<DataType> = None;
    for value in column {
        let next = match value {
            Value::Null => continue,
            Value::Bool(_) => DataType::Boolean,
            Value::Int(_) => DataType::Int64,
            Value::Float(_) => DataType::Float64,
            Value::Text(_) => DataType::Utf8,
        };
        match &ty {
            Some(existing) if existing != &next => {
                return Err("arrow chunk: mixed column types".to_string());
            }
            None => ty = Some(next),
            _ => {}
        }
    }
    Ok(ty.unwrap_or(DataType::Null))
}

fn to_array(column: &[Value], ty: DataType) -> Result<ArrayRef, String> {
    let array: ArrayRef = match ty {
        DataType::Boolean => Arc::new(BooleanArray::from(
            column
                .iter()
                .map(|value| match value {
                    Value::Bool(value) => Some(*value),
                    Value::Null => None,
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )),
        DataType::Int64 => Arc::new(Int64Array::from(
            column
                .iter()
                .map(|value| match value {
                    Value::Int(value) => Some(*value),
                    Value::Null => None,
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )),
        DataType::Float64 => Arc::new(Float64Array::from(
            column
                .iter()
                .map(|value| match value {
                    Value::Float(value) => Some(*value),
                    Value::Null => None,
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )),
        DataType::Utf8 => {
            let values: Vec<Option<&str>> = column
                .iter()
                .map(|value| match value {
                    Value::Text(value) => Some(value.as_str()),
                    _ => None,
                })
                .collect();
            Arc::new(StringArray::from(values))
        }
        DataType::Null => Arc::new(NullArray::new(column.len())),
        other => return Err(format!("arrow chunk: unsupported type {other:?}")),
    };
    Ok(array)
}

fn column_to_values(array: &ArrayRef, indices: &[usize]) -> Result<Vec<Value>, String> {
    if array.data_type() == &DataType::Null {
        return Ok(vec![Value::Null; indices.len()]);
    }
    if let Some(array) = array.as_any().downcast_ref::<BooleanArray>() {
        return Ok(indices
            .iter()
            .map(|index| {
                if array.is_null(*index) {
                    Value::Null
                } else {
                    Value::Bool(array.value(*index))
                }
            })
            .collect());
    }
    if let Some(array) = array.as_any().downcast_ref::<Int64Array>() {
        return Ok(indices
            .iter()
            .map(|index| {
                if array.is_null(*index) {
                    Value::Null
                } else {
                    Value::Int(array.value(*index))
                }
            })
            .collect());
    }
    if let Some(array) = array.as_any().downcast_ref::<Float64Array>() {
        return Ok(indices
            .iter()
            .map(|index| {
                if array.is_null(*index) {
                    Value::Null
                } else {
                    Value::Float(array.value(*index))
                }
            })
            .collect());
    }
    if let Some(array) = array.as_any().downcast_ref::<StringArray>() {
        return Ok(indices
            .iter()
            .map(|index| {
                if array.is_null(*index) {
                    Value::Null
                } else {
                    Value::Text(array.value(*index).to_string())
                }
            })
            .collect());
    }
    Err(format!("unsupported Arrow type {:?}", array.data_type()))
}
