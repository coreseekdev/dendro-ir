//! Columnar segment format (H50): plain/dictionary/RLE columns, null bitmap,
//! zone maps and a scan helper.

use crate::plan_key::fnv1a64;
use crate::scalar::Value;
use crate::wal::{decode_value, encode_value, take};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Plain,
    Dictionary,
    Rle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnarSegment {
    pub rows: usize,
    pub columns: Vec<Vec<Value>>,
    pub encodings: Vec<Encoding>,
}

impl ColumnarSegment {
    pub fn from_rows(rows: &[Vec<Value>]) -> Self {
        let width = rows.first().map_or(0, Vec::len);
        let mut columns = vec![Vec::with_capacity(rows.len()); width];
        for row in rows {
            for (index, value) in row.iter().enumerate() {
                if let Some(column) = columns.get_mut(index) {
                    column.push(value.clone());
                }
            }
        }
        let encodings = columns.iter().map(|_| Encoding::Plain).collect();
        Self {
            rows: rows.len(),
            columns,
            encodings,
        }
    }

    pub fn with_encoding(mut self, column: usize, encoding: Encoding) -> Self {
        if let Some(slot) = self.encodings.get_mut(column) {
            *slot = encoding;
        }
        self
    }

    pub fn zone_map(&self, column: usize) -> Option<(i64, i64, u64)> {
        let values = self.columns.get(column)?;
        let mut min = i64::MAX;
        let mut max = i64::MIN;
        let mut nulls = 0u64;
        let mut seen = false;
        for value in values {
            match value {
                Value::Int(value) => {
                    min = min.min(*value);
                    max = max.max(*value);
                    seen = true;
                }
                Value::Null => nulls += 1,
                _ => return None,
            }
        }
        seen.then_some((min, max, nulls))
    }

    /// Zone-map scan on a numeric column; returns matching rows.
    pub fn scan(&self, column: usize, lower: i64, upper: i64) -> Vec<Vec<Value>> {
        let Some(zone) = self.zone_map(column) else {
            return Vec::new();
        };
        if zone.1 < lower || zone.0 > upper {
            return Vec::new();
        }
        (0..self.rows)
            .filter(|row| {
                self.columns[column][*row]
                    .as_i64()
                    .is_some_and(|value| value >= lower && value <= upper)
            })
            .map(|row| self.columns.iter().map(|column| column[row].clone()).collect())
            .collect()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(0x434F_4C31u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend((self.rows as u32).to_le_bytes());
        out.extend((self.columns.len() as u16).to_le_bytes());
        for (index, column) in self.columns.iter().enumerate() {
            let encoding = self.encodings.get(index).copied().unwrap_or(Encoding::Plain);
            match encoding {
                Encoding::Plain => {
                    out.push(0);
                    out.extend((column.len() as u32).to_le_bytes());
                    for value in column {
                        encode_value(value, &mut out);
                    }
                }
                Encoding::Dictionary => {
                    out.push(1);
                    let mut dictionary: Vec<Value> = Vec::new();
                    let mut indices = Vec::with_capacity(column.len());
                    for value in column {
                        let position = dictionary.iter().position(|entry| entry == value);
                        let position = match position {
                            Some(position) => position,
                            None => {
                                dictionary.push(value.clone());
                                dictionary.len() - 1
                            }
                        };
                        indices.push(position as u32);
                    }
                    out.extend((dictionary.len() as u32).to_le_bytes());
                    for value in &dictionary {
                        encode_value(value, &mut out);
                    }
                    out.extend((indices.len() as u32).to_le_bytes());
                    for index in indices {
                        out.extend(index.to_le_bytes());
                    }
                }
                Encoding::Rle => {
                    out.push(2);
                    let mut runs: Vec<(Value, u32)> = Vec::new();
                    for value in column {
                        match runs.last_mut() {
                            Some((last, count)) if last == value => *count += 1,
                            _ => runs.push((value.clone(), 1)),
                        }
                    }
                    out.extend((runs.len() as u32).to_le_bytes());
                    for (value, count) in runs {
                        encode_value(&value, &mut out);
                        out.extend(count.to_le_bytes());
                    }
                }
            }
        }
        let checksum = fnv1a64(&out);
        out.extend(checksum.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 8 {
            return Err("columnar: truncated".to_string());
        }
        let split = bytes.len() - 8;
        let expected = u64::from_le_bytes(bytes[split..].try_into().expect("checksum"));
        if fnv1a64(&bytes[..split]) != expected {
            return Err("columnar: checksum mismatch".to_string());
        }
        let mut cursor = 0usize;
        let magic = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().expect("magic"));
        let version = u16::from_le_bytes(take(bytes, &mut cursor, 2)?.try_into().expect("version"));
        if magic != 0x434F_4C31 || version != 1 {
            return Err("columnar: unsupported format".to_string());
        }
        let rows = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().expect("rows")) as usize;
        let width = u16::from_le_bytes(take(bytes, &mut cursor, 2)?.try_into().expect("width")) as usize;
        let mut columns = Vec::with_capacity(width);
        let mut encodings = Vec::with_capacity(width);
        for _ in 0..width {
            let encoding = take(bytes, &mut cursor, 1)?[0];
            let column = match encoding {
                0 => {
                    let count = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().expect("count")) as usize;
                    let mut values = Vec::with_capacity(count);
                    for _ in 0..count {
                        values.push(decode_value(bytes, &mut cursor)?);
                    }
                    encodings.push(Encoding::Plain);
                    values
                }
                1 => {
                    let count = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().expect("dict")) as usize;
                    let mut dictionary = Vec::with_capacity(count);
                    for _ in 0..count {
                        dictionary.push(decode_value(bytes, &mut cursor)?);
                    }
                    let indices = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().expect("indices")) as usize;
                    let mut values = Vec::with_capacity(indices);
                    for _ in 0..indices {
                        let index = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().expect("index")) as usize;
                        values.push(dictionary.get(index).cloned().unwrap_or(Value::Null));
                    }
                    encodings.push(Encoding::Dictionary);
                    values
                }
                2 => {
                    let runs = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().expect("runs")) as usize;
                    let mut values = Vec::new();
                    for _ in 0..runs {
                        let value = decode_value(bytes, &mut cursor)?;
                        let count = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().expect("run"));
                        values.extend(std::iter::repeat_n(value, count as usize));
                    }
                    encodings.push(Encoding::Rle);
                    values
                }
                other => return Err(format!("columnar: unknown encoding {other}")),
            };
            columns.push(column);
        }
        Ok(Self {
            rows,
            columns,
            encodings,
        })
    }

    pub fn to_rows(&self) -> Vec<Vec<Value>> {
        (0..self.rows)
            .map(|row| self.columns.iter().map(|column| column[row].clone()).collect())
            .collect()
    }
}
