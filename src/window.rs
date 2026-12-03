//! Window function semantics shared by the reference VM and the Arrow path.
//!
//! A window operator carries one `u32` payload:
//!
//! `[partition_count, keys..., order_count, (column, ascending)..., function]`
//!
//! with an optional tail (always emitted by lowering, absent in older plans):
//!
//! `[frame_mode, start_kind, start_n, end_kind, end_n, arg_column, offset]`
//!
//! `arg_column == u32::MAX` means "no argument" (ranking, `count(*)`).
//! `offset` is the NTILE bucket count or the LAG/LEAD offset.  Functions are
//! row_number, rank, dense_rank, ntile, lag, lead, count, sum, avg, min, max.

use crate::scalar::Value;
use crate::vm::Chunk;

pub const FN_ROW_NUMBER: u32 = 0;
pub const FN_RANK: u32 = 1;
pub const FN_DENSE_RANK: u32 = 2;
pub const FN_NTILE: u32 = 3;
pub const FN_LAG: u32 = 4;
pub const FN_LEAD: u32 = 5;
pub const FN_COUNT: u32 = 6;
pub const FN_SUM: u32 = 7;
pub const FN_AVG: u32 = 8;
pub const FN_MIN: u32 = 9;
pub const FN_MAX: u32 = 10;
pub const FN_LAST: u32 = FN_MAX;

pub const NO_ARG: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameMode {
    Rows,
    Range,
    Groups,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    UnboundedPreceding,
    Preceding(u32),
    CurrentRow,
    Following(u32),
    UnboundedFollowing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSpec {
    pub mode: FrameMode,
    pub start: Bound,
    pub end: Bound,
}

/// Rows removed from the frame after its bounds are resolved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameExclusion {
    #[default]
    NoOthers,
    CurrentRow,
    Group,
    Ties,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowSpec {
    pub partitions: Vec<usize>,
    pub order: Vec<(usize, bool)>,
    pub function: u32,
    pub frame: FrameSpec,
    pub exclude: FrameExclusion,
    pub arg: Option<usize>,
    pub offset: u32,
}

impl WindowSpec {
    /// Parse and validate a window payload.
    pub fn parse(payload: &[u32]) -> Result<Self, String> {
        let mut index = 0usize;
        let partition_count = *payload
            .first()
            .ok_or_else(|| "vm: window payload is empty".to_string())? as usize;
        index += 1;
        let partitions = payload
            .get(index..index + partition_count)
            .ok_or_else(|| "vm: window partition keys truncated".to_string())?
            .iter()
            .map(|column| *column as usize)
            .collect();
        index += partition_count;
        let order_count = *payload
            .get(index)
            .ok_or_else(|| "vm: window order section missing".to_string())?
            as usize;
        index += 1;
        let mut order = Vec::with_capacity(order_count);
        for _ in 0..order_count {
            let column = *payload
                .get(index)
                .ok_or_else(|| "vm: window order keys truncated".to_string())?
                as usize;
            let ascending = *payload
                .get(index + 1)
                .ok_or_else(|| "vm: window order keys truncated".to_string())?
                != 0;
            order.push((column, ascending));
            index += 2;
        }
        let function = *payload
            .get(index)
            .ok_or_else(|| "vm: window function missing".to_string())?;
        if function > FN_LAST {
            return Err(format!("vm: unknown window function {function}"));
        }
        let (frame, exclude, arg, offset) = match payload.get(index + 1..) {
            None | Some([]) => {
                let end = if order.is_empty() {
                    Bound::UnboundedFollowing
                } else {
                    Bound::CurrentRow
                };
                (
                    FrameSpec {
                        mode: FrameMode::Range,
                        start: Bound::UnboundedPreceding,
                        end,
                    },
                    FrameExclusion::NoOthers,
                    None,
                    1,
                )
            }
            Some(tail) => {
                if tail.len() < 7 {
                    return Err("vm: window frame spec truncated".to_string());
                }
                let mode = match tail[0] {
                    1 => FrameMode::Rows,
                    2 => FrameMode::Range,
                    3 => FrameMode::Groups,
                    other => return Err(format!("vm: unknown window frame mode {other}")),
                };
                let frame = FrameSpec {
                    mode,
                    start: decode_bound("start", tail[1], tail[2])?,
                    end: decode_bound("end", tail[3], tail[4])?,
                };
                validate_frame(frame)?;
                let arg = if tail[5] == NO_ARG {
                    None
                } else {
                    Some(tail[5] as usize)
                };
                let exclude = match tail.get(7) {
                    None | Some(0) => FrameExclusion::NoOthers,
                    Some(1) => FrameExclusion::CurrentRow,
                    Some(2) => FrameExclusion::Group,
                    Some(3) => FrameExclusion::Ties,
                    Some(other) => {
                        return Err(format!("vm: unknown window frame exclusion {other}"));
                    }
                };
                (frame, exclude, arg, tail[6])
            }
        };
        if matches!(function, FN_NTILE) && offset == 0 {
            return Err("vm: ntile requires a positive bucket count".to_string());
        }
        Ok(Self {
            partitions,
            order,
            function,
            frame,
            exclude,
            arg,
            offset,
        })
    }

    fn requires_argument(&self) -> bool {
        matches!(
            self.function,
            FN_LAG | FN_LEAD | FN_SUM | FN_AVG | FN_MIN | FN_MAX
        )
    }
}

/// Relative position of a bound inside a partition; used to reject frames whose
/// start lies after their end.  `ROWS`/`GROUPS` offsets and the
/// unbounded/current bounds all share this ordering.
fn rank_of(bound: Bound) -> i64 {
    match bound {
        Bound::UnboundedPreceding => i64::MIN,
        Bound::Preceding(amount) => -(amount as i64),
        Bound::CurrentRow => 0,
        Bound::Following(amount) => amount as i64,
        Bound::UnboundedFollowing => i64::MAX,
    }
}

/// Validate a frame described by raw payload pieces (used by lowering, which
/// encodes the tail before the VM ever sees it).
pub fn validate_bounds(
    start_kind: u32,
    start_n: u32,
    end_kind: u32,
    end_n: u32,
) -> Result<(), String> {
    let frame = FrameSpec {
        mode: FrameMode::Rows,
        start: decode_bound("start", start_kind, start_n)?,
        end: decode_bound("end", end_kind, end_n)?,
    };
    validate_frame(frame)
}

fn decode_bound(which: &str, kind: u32, amount: u32) -> Result<Bound, String> {
    match kind {
        0 => Ok(Bound::UnboundedPreceding),
        1 => Ok(Bound::Preceding(amount)),
        2 => Ok(Bound::CurrentRow),
        3 => Ok(Bound::Following(amount)),
        4 => Ok(Bound::UnboundedFollowing),
        other => Err(format!("vm: unknown window frame {which} bound {other}")),
    }
}

fn validate_frame(frame: FrameSpec) -> Result<(), String> {
    if matches!(frame.start, Bound::UnboundedFollowing) {
        return Err("vm: window frame cannot start at UNBOUNDED FOLLOWING".to_string());
    }
    if matches!(frame.end, Bound::UnboundedPreceding) {
        return Err("vm: window frame cannot end at UNBOUNDED PRECEDING".to_string());
    }
    if rank_of(frame.start) > rank_of(frame.end) {
        return Err("vm: window frame start is after its end".to_string());
    }
    if frame.mode == FrameMode::Range {
        let offset = matches!(
            frame.start,
            Bound::Preceding(_) | Bound::Following(_)
        ) || matches!(frame.end, Bound::Preceding(_) | Bound::Following(_));
        if offset {
            return Err(
                "vm: RANGE frames with numeric offsets are not supported; use ROWS or GROUPS"
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// One row plus the peer group it belongs to inside its sorted partition.
struct SortedRow {
    row: Vec<Value>,
    peer_start: usize,
    peer_end: usize,
    peer_group: usize,
}

/// Compute one window partition at a time and return rows in the reference VM's
/// order: partitions in first-appearance order, rows sorted inside a partition.
pub fn compute(rows: Vec<Vec<Value>>, spec: &WindowSpec) -> Result<Vec<Vec<Value>>, String> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if spec.requires_argument() && spec.arg.is_none() {
        return Err("vm: window function requires an argument column".to_string());
    }
    if spec.arg.is_some_and(|column| column >= width) {
        return Err("vm: window argument column out of range".to_string());
    }

    let mut groups: Vec<(Vec<Value>, Vec<Vec<Value>>)> = Vec::new();
    for row in rows {
        let key: Vec<Value> = spec
            .partitions
            .iter()
            .map(|column| row.get(*column).cloned().unwrap_or(Value::Null))
            .collect();
        match groups.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, bucket)) => bucket.push(row),
            None => groups.push((key, vec![row])),
        }
    }

    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    for (_, mut bucket) in groups {
        bucket.sort_by(|left, right| compare_order(left, right, &spec.order));
        let sorted = mark_peers(bucket, &spec.order);
        let len = sorted.len();
        let mut values = Vec::with_capacity(len);
        for (position, entry) in sorted.iter().enumerate() {
            let value = match spec.function {
                FN_ROW_NUMBER => Value::Int(position as i64 + 1),
                FN_RANK => Value::Int(entry.peer_start as i64 + 1),
                FN_DENSE_RANK => Value::Int(entry.peer_group as i64 + 1),
                FN_NTILE => {
                    let buckets = spec.offset as usize;
                    Value::Int((position * buckets / len + 1) as i64)
                }
                FN_LAG | FN_LEAD => {
                    let offset = spec.offset as usize;
                    let target = if spec.function == FN_LAG {
                        position.checked_sub(offset)
                    } else {
                        position.checked_add(offset).filter(|index| *index < len)
                    };
                    match target {
                        Some(index) => sorted[index]
                            .row
                            .get(spec.arg.expect("lag/lead has an argument"))
                            .cloned()
                            .unwrap_or(Value::Null),
                        None => Value::Null,
                    }
                }
                _ => {
                    let (lo, hi) = frame_bounds(&sorted, position, spec.frame)?;
                    aggregate(&sorted, lo, hi, position, spec)?
                }
            };
            values.push(value);
        }
        for (mut entry, value) in sorted.into_iter().zip(values) {
            entry.row.push(value);
            out_rows.push(entry.row);
        }
    }
    Ok(out_rows)
}

/// Compute a whole chunk, keeping the reference VM's row order.
pub fn compute_chunk(chunk: &Chunk, spec: &WindowSpec) -> Result<Chunk, String> {
    let mut rows = Vec::with_capacity(chunk.len());
    for index in 0..chunk.len() {
        rows.push(
            chunk
                .row(index)
                .ok_or_else(|| "vm: row out of range".to_string())?,
        );
    }
    let computed = compute(rows, spec)?;
    if computed.is_empty() {
        return Chunk::new(Vec::new());
    }
    let width = computed[0].len();
    let mut columns: Vec<Vec<Value>> = vec![Vec::with_capacity(computed.len()); width];
    for row in computed {
        for (index, column) in columns.iter_mut().enumerate() {
            column.push(row.get(index).cloned().unwrap_or(Value::Null));
        }
    }
    Chunk::new(columns)
}

fn mark_peers(rows: Vec<Vec<Value>>, order: &[(usize, bool)]) -> Vec<SortedRow> {
    let len = rows.len();
    let mut out: Vec<SortedRow> = Vec::with_capacity(len);
    let mut start = 0usize;
    let mut group = 0usize;
    for position in 0..len {
        let new_peer = position == 0
            || !same_peer(&rows[position - 1], &rows[position], order);
        if new_peer {
            if position > 0 {
                for entry in out.iter_mut().skip(start).take(position - start) {
                    entry.peer_end = position;
                }
            }
            start = position;
            if position > 0 {
                group += 1;
            }
        }
        out.push(SortedRow {
            row: rows[position].clone(),
            peer_start: start,
            peer_end: 0,
            peer_group: group,
        });
    }
    for entry in out.iter_mut().skip(start) {
        entry.peer_end = len;
    }
    out
}

fn same_peer(left: &[Value], right: &[Value], order: &[(usize, bool)]) -> bool {
    order.iter().all(|(column, _)| {
        match (
            left.get(*column).unwrap_or(&Value::Null),
            right.get(*column).unwrap_or(&Value::Null),
        ) {
            (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
            (a, b) => a == b,
        }
    })
}

fn frame_bounds(
    rows: &[SortedRow],
    position: usize,
    frame: FrameSpec,
) -> Result<(usize, usize), String> {
    let len = rows.len();
    let lo = match frame.mode {
        FrameMode::Rows => row_bound(frame.start, position, len, true),
        FrameMode::Range => match frame.start {
            Bound::UnboundedPreceding => 0,
            Bound::CurrentRow => rows[position].peer_start,
            Bound::UnboundedFollowing => return Err(frame_error(frame)),
            Bound::Preceding(_) | Bound::Following(_) => return Err(frame_error(frame)),
        },
        FrameMode::Groups => {
            let group = rows[position].peer_group;
            match frame.start {
                Bound::UnboundedPreceding => 0,
                Bound::CurrentRow => rows[position].peer_start,
                Bound::Preceding(n) => match group.checked_sub(n as usize) {
                    Some(target) => group_range(rows, target).0,
                    None => 0,
                },
                Bound::Following(n) => match group.checked_add(n as usize) {
                    Some(target) if target <= last_group(rows) => group_range(rows, target).0,
                    _ => len,
                },
                Bound::UnboundedFollowing => return Err(frame_error(frame)),
            }
        }
    };
    let hi = match frame.mode {
        FrameMode::Rows => row_bound(frame.end, position, len, false),
        FrameMode::Range => match frame.end {
            Bound::UnboundedFollowing => len,
            Bound::CurrentRow => rows[position].peer_end,
            Bound::UnboundedPreceding => return Err(frame_error(frame)),
            Bound::Preceding(_) | Bound::Following(_) => return Err(frame_error(frame)),
        },
        FrameMode::Groups => {
            let group = rows[position].peer_group;
            match frame.end {
                Bound::UnboundedFollowing => len,
                Bound::CurrentRow => rows[position].peer_end,
                Bound::Preceding(n) => match group.checked_sub(n as usize) {
                    Some(target) => group_range(rows, target).1,
                    None => 0,
                },
                Bound::Following(n) => match group.checked_add(n as usize) {
                    Some(target) if target <= last_group(rows) => group_range(rows, target).1,
                    _ => len,
                },
                Bound::UnboundedPreceding => return Err(frame_error(frame)),
            }
        }
    };
    if hi <= lo {
        return Ok((0, 0));
    }
    Ok((lo, hi))
}

fn frame_error(frame: FrameSpec) -> String {
    format!("vm: unsupported window frame {frame:?}")
}

fn row_bound(bound: Bound, position: usize, len: usize, start: bool) -> usize {
    match bound {
        Bound::UnboundedPreceding => 0,
        Bound::Preceding(n) => position.saturating_sub(n as usize),
        Bound::CurrentRow => {
            if start {
                position
            } else {
                position + 1
            }
        }
        Bound::Following(n) => {
            let target = position.saturating_add(n as usize);
            if start {
                target.min(len)
            } else {
                (target + 1).min(len)
            }
        }
        Bound::UnboundedFollowing => len,
    }
}

fn last_group(rows: &[SortedRow]) -> usize {
    rows.last().map_or(0, |row| row.peer_group)
}

/// Row range `[start, end)` of peer group `group`.
fn group_range(rows: &[SortedRow], group: usize) -> (usize, usize) {
    let start = rows
        .iter()
        .position(|row| row.peer_group == group)
        .unwrap_or(rows.len());
    let end = rows
        .iter()
        .rposition(|row| row.peer_group == group)
        .map_or(start, |index| index + 1);
    (start, end)
}

/// Rows removed by `EXCLUDE` after the frame bounds are known.
fn is_excluded(
    rows: &[SortedRow],
    index: usize,
    position: usize,
    exclude: FrameExclusion,
) -> bool {
    let current = &rows[position];
    let peer = index >= current.peer_start && index < current.peer_end;
    match exclude {
        FrameExclusion::NoOthers => false,
        FrameExclusion::CurrentRow => index == position,
        FrameExclusion::Group => peer,
        FrameExclusion::Ties => peer && index != position,
    }
}

fn aggregate(
    rows: &[SortedRow],
    lo: usize,
    hi: usize,
    position: usize,
    spec: &WindowSpec,
) -> Result<Value, String> {
    let frame: Vec<&SortedRow> = rows[lo..hi]
        .iter()
        .enumerate()
        .filter(|(offset, _)| !is_excluded(rows, lo + offset, position, spec.exclude))
        .map(|(_, row)| row)
        .collect();
    match spec.function {
        FN_COUNT => {
            let count = match spec.arg {
                None => frame.len() as i64,
                Some(column) => frame
                    .iter()
                    .filter(|row| row.row.get(column).is_some_and(|value| !value.is_null()))
                    .count() as i64,
            };
            Ok(Value::Int(count))
        }
        FN_SUM => {
            let mut int_sum = 0i64;
            let mut float_sum = 0f64;
            let mut floating = false;
            let mut seen = false;
            for row in frame {
                match row.row.get(spec.arg.unwrap()) {
                    Some(Value::Int(value)) => {
                        seen = true;
                        int_sum = int_sum
                            .checked_add(*value)
                            .ok_or_else(|| "vm: window sum overflow".to_string())?;
                        float_sum += *value as f64;
                    }
                    Some(Value::Float(value)) => {
                        seen = true;
                        floating = true;
                        float_sum += value;
                    }
                    _ => {}
                }
            }
            if !seen {
                Ok(Value::Null)
            } else if floating {
                Ok(Value::Float(float_sum))
            } else {
                Ok(Value::Int(int_sum))
            }
        }
        FN_AVG => {
            let mut sum = 0f64;
            let mut count = 0i64;
            for row in frame {
                match row.row.get(spec.arg.unwrap()) {
                    Some(Value::Int(value)) => {
                        sum += *value as f64;
                        count += 1;
                    }
                    Some(Value::Float(value)) => {
                        sum += value;
                        count += 1;
                    }
                    _ => {}
                }
            }
            if count == 0 {
                Ok(Value::Null)
            } else {
                Ok(Value::Float(sum / count as f64))
            }
        }
        FN_MIN | FN_MAX => {
            let mut best: Option<&Value> = None;
            for row in frame {
                let Some(value) = row.row.get(spec.arg.unwrap()) else {
                    continue;
                };
                if value.is_null() {
                    continue;
                }
                best = match best {
                    None => Some(value),
                    Some(current) => {
                        let ordering = compare_values(value, current);
                        let replace = if spec.function == FN_MIN {
                            ordering == std::cmp::Ordering::Less
                        } else {
                            ordering == std::cmp::Ordering::Greater
                        };
                        Some(if replace { value } else { current })
                    }
                };
            }
            Ok(best.cloned().unwrap_or(Value::Null))
        }
        other => Err(format!("vm: window function {other} is not an aggregate")),
    }
}

fn compare_order(left: &[Value], right: &[Value], order: &[(usize, bool)]) -> std::cmp::Ordering {
    for (column, ascending) in order {
        let left = left.get(*column).unwrap_or(&Value::Null);
        let right = right.get(*column).unwrap_or(&Value::Null);
        let ordering = compare_order_value(left, right, *ascending);
        if ordering != std::cmp::Ordering::Equal {
            return ordering;
        }
    }
    std::cmp::Ordering::Equal
}

/// ORDER BY comparison with PostgreSQL NULL placement: NULLS LAST for ASC,
/// NULLS FIRST for DESC.  Two NULLs are peers.
pub fn compare_order_value(left: &Value, right: &Value, ascending: bool) -> std::cmp::Ordering {
    match (left.is_null(), right.is_null()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => {
            if ascending {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            }
        }
        (false, true) => {
            if ascending {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        }
        (false, false) => {
            let ordering = compare_values(left, right);
            if ascending {
                ordering
            } else {
                ordering.reverse()
            }
        }
    }
}

pub fn compare_values(left: &Value, right: &Value) -> std::cmp::Ordering {
    match (left, right) {
        (Value::Int(left), Value::Int(right)) => left.cmp(right),
        (Value::Float(left), Value::Float(right)) => left.total_cmp(right),
        (Value::Text(left), Value::Text(right)) => left.cmp(right),
        (Value::Bool(left), Value::Bool(right)) => left.cmp(right),
        _ => std::cmp::Ordering::Equal,
    }
}
