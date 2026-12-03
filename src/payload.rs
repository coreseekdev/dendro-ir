//! Typed views over an operator's payload words.
//!
//! Payloads travel as `Vec<u32>` so they survive the bitcode round-trip
//! unchanged; these types give them a checked shape (table, index, key columns
//! and key ranges for scans).  Aggregates already use their own payload layout
//! in the VM.

/// Column encoding chosen for a scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnEncoding {
    Plain,
    Dictionary,
    BitPacked,
}

impl ColumnEncoding {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Plain => 0,
            Self::Dictionary => 1,
            Self::BitPacked => 2,
        }
    }

    pub fn from_u32(value: u32) -> Result<Self, String> {
        match value {
            0 => Ok(Self::Plain),
            1 => Ok(Self::Dictionary),
            2 => Ok(Self::BitPacked),
            other => Err(format!("payload: unknown column encoding {other}")),
        }
    }
}

/// Pick an encoding from table statistics: cardinality decides dictionary,
/// the min/max span decides bit packing.  This is the entry point planners
/// should use — no width guess is needed.
pub fn choose_encoding_from_stats(
    rows: u64,
    ndv: u64,
    stats: &crate::meta::ColumnStats,
) -> ColumnEncoding {
    if rows == 0 {
        return ColumnEncoding::Plain;
    }
    // Few distinct values relative to the row count: a dictionary pays for itself.
    if ndv > 0 && ndv.saturating_mul(4) < rows {
        return ColumnEncoding::Dictionary;
    }
    let bits = stats.value_bits();
    if bits > 0 && bits <= 8 {
        return ColumnEncoding::BitPacked;
    }
    ColumnEncoding::Plain
}

/// Pick an encoding from an explicit cardinality and width estimate.
pub fn choose_encoding(rows: u64, ndv: u64, width_bits: u32) -> ColumnEncoding {
    if ndv > 0 && ndv.saturating_mul(4) < rows {
        return ColumnEncoding::Dictionary;
    }
    if width_bits > 0 && width_bits <= 8 {
        return ColumnEncoding::BitPacked;
    }
    ColumnEncoding::Plain
}

/// One end of a key range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    Unbounded,
    Inclusive(i64),
    Exclusive(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyRange {
    pub column: u32,
    pub lower: Bound,
    pub upper: Bound,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanSpec {
    pub table: u32,
    pub index: Option<u32>,
    pub keys: Vec<u32>,
    pub ranges: Vec<KeyRange>,
    /// Logical snapshot the scan reads.  A plan never implies "latest".
    pub as_of: Option<i64>,
    /// Branch the scan reads, when the table is branch-scoped.
    pub branch: Option<u32>,
    /// Engine-private codec id (columnar/vector/FTS, ...); `None` is the
    /// row-oriented default.
    pub engine: Option<u32>,
    /// Engine-private payload words, opaque to the generic executor.
    pub engine_payload: Vec<u32>,
    /// Column encoding chosen by the planner.
    pub encoding: Option<ColumnEncoding>,
    /// Coverage interval `[start, end]` of the scanned keyspace.
    pub coverage: Option<(i64, i64)>,
    /// Placement hint: the node that owns the range.
    pub locality: Option<u32>,
    /// Deletion-vector version the scan must apply (columnar engines).
    pub deletion_vector: Option<u64>,
    /// Oldest snapshot this scan may read; earlier snapshots are expired.
    pub retention_start: Option<i64>,
    /// Commit at which the scanned rows were tombstoned, when pinned.
    pub tombstone_at: Option<i64>,
}

const NO_INDEX: u32 = u32::MAX;

impl ScanSpec {
    pub fn new(table: u32) -> Self {
        Self {
            table,
            ..Self::default()
        }
    }

    pub fn with_index(mut self, index: u32) -> Self {
        self.index = Some(index);
        self
    }

    pub fn with_keys(mut self, keys: impl IntoIterator<Item = u32>) -> Self {
        self.keys = keys.into_iter().collect();
        self
    }

    pub fn with_range(mut self, range: KeyRange) -> Self {
        self.ranges.push(range);
        self
    }

    pub fn with_snapshot(mut self, as_of: i64) -> Self {
        self.as_of = Some(as_of);
        self
    }

    pub fn with_branch(mut self, branch: u32) -> Self {
        self.branch = Some(branch);
        self
    }

    pub fn with_engine(mut self, engine: u32, payload: impl IntoIterator<Item = u32>) -> Self {
        self.engine = Some(engine);
        self.engine_payload = payload.into_iter().collect();
        self
    }

    pub fn with_encoding(mut self, encoding: ColumnEncoding) -> Self {
        self.encoding = Some(encoding);
        self
    }

    pub fn with_coverage(mut self, start: i64, end: i64) -> Self {
        self.coverage = Some((start, end));
        self
    }

    pub fn with_locality(mut self, node: u32) -> Self {
        self.locality = Some(node);
        self
    }

    pub fn with_deletion_vector(mut self, id: u64) -> Self {
        self.deletion_vector = Some(id);
        self
    }

    pub fn with_retention_start(mut self, start: i64) -> Self {
        self.retention_start = Some(start);
        self
    }

    pub fn with_tombstone_at(mut self, commit: i64) -> Self {
        self.tombstone_at = Some(commit);
        self
    }

    pub fn encode(&self) -> Vec<u32> {
        let mut out = vec![self.table, self.index.unwrap_or(NO_INDEX)];
        out.push(self.keys.len() as u32);
        out.extend(self.keys.iter().copied());
        out.push(self.ranges.len() as u32);
        for range in &self.ranges {
            out.push(range.column);
            out.push(bound_kind(range.lower));
            out.push(bound_low(range.lower));
            out.push(bound_high(range.lower));
            out.push(bound_kind(range.upper));
            out.push(bound_low(range.upper));
            out.push(bound_high(range.upper));
        }
        // Optional tail: older payloads end here and decode as "no snapshot".
        out.push(self.as_of.map_or(0, |_| 1));
        out.push(self.as_of.unwrap_or(0) as u64 as u32);
        out.push((self.as_of.unwrap_or(0) as u64 >> 32) as u32);
        out.push(self.branch.map_or(0, |_| 1));
        out.push(self.branch.unwrap_or(0));
        out.push(self.engine.map_or(0, |_| 1));
        out.push(self.engine.unwrap_or(0));
        out.push(self.engine_payload.len() as u32);
        out.extend(self.engine_payload.iter().copied());
        out.push(self.encoding.map_or(0, |_| 1));
        out.push(self.encoding.map_or(0, |encoding| encoding.as_u32()));
        out.push(self.coverage.map_or(0, |_| 1));
        let (start, end) = self.coverage.unwrap_or((0, 0));
        out.push(start as u64 as u32);
        out.push((start as u64 >> 32) as u32);
        out.push(end as u64 as u32);
        out.push((end as u64 >> 32) as u32);
        out.push(self.locality.map_or(0, |_| 1));
        out.push(self.locality.unwrap_or(0));
        // 0.2 tail: deletion vector / retention / tombstone.
        out.push(self.deletion_vector.map_or(0, |_| 1));
        let dv = self.deletion_vector.unwrap_or(0);
        out.push(dv as u32);
        out.push((dv >> 32) as u32);
        out.push(self.retention_start.map_or(0, |_| 1));
        let retention = self.retention_start.unwrap_or(0) as u64;
        out.push(retention as u32);
        out.push((retention >> 32) as u32);
        out.push(self.tombstone_at.map_or(0, |_| 1));
        let tombstone = self.tombstone_at.unwrap_or(0) as u64;
        out.push(tombstone as u32);
        out.push((tombstone >> 32) as u32);
        out
    }

    pub fn decode(payload: &[u32]) -> Result<Self, String> {
        if payload.len() < 3 {
            return Err("payload: scan spec truncated".to_string());
        }
        let table = payload[0];
        let index = (payload[1] != NO_INDEX).then_some(payload[1]);
        let mut cursor = 2usize;
        let key_count = payload[cursor] as usize;
        cursor += 1;
        if cursor + key_count > payload.len() {
            return Err("payload: scan keys truncated".to_string());
        }
        let keys = payload[cursor..cursor + key_count].to_vec();
        cursor += key_count;
        if cursor >= payload.len() {
            return Err("payload: scan ranges truncated".to_string());
        }
        let range_count = payload[cursor] as usize;
        cursor += 1;
        if cursor + range_count * 7 > payload.len() {
            return Err("payload: scan ranges truncated".to_string());
        }
        let mut ranges = Vec::with_capacity(range_count);
        for _ in 0..range_count {
            let column = payload[cursor];
            let lower = decode_bound(
                payload[cursor + 1],
                payload[cursor + 2],
                payload[cursor + 3],
            )?;
            let upper = decode_bound(
                payload[cursor + 4],
                payload[cursor + 5],
                payload[cursor + 6],
            )?;
            ranges.push(KeyRange {
                column,
                lower,
                upper,
            });
            cursor += 7;
        }
        let mut as_of = None;
        let mut branch = None;
        if cursor < payload.len() {
            if cursor + 5 > payload.len() {
                return Err("payload: scan snapshot truncated".to_string());
            }
            if payload[cursor] != 0 {
                as_of = Some(((payload[cursor + 2] as u64) << 32 | payload[cursor + 1] as u64) as i64);
            }
            if payload[cursor + 3] != 0 {
                branch = Some(payload[cursor + 4]);
            }
            cursor += 5;
        }
        let mut engine = None;
        let mut engine_payload = Vec::new();
        if cursor < payload.len() {
            if cursor + 3 > payload.len() {
                return Err("payload: scan engine truncated".to_string());
            }
            if payload[cursor] != 0 {
                engine = Some(payload[cursor + 1]);
            }
            let len = payload[cursor + 2] as usize;
            let start = cursor + 3;
            if start + len > payload.len() {
                return Err("payload: scan engine payload truncated".to_string());
            }
            engine_payload.extend_from_slice(&payload[start..start + len]);
            cursor = start + len;
        }
        let mut encoding = None;
        if cursor < payload.len() {
            if cursor + 2 > payload.len() {
                return Err("payload: scan encoding truncated".to_string());
            }
            if payload[cursor] != 0 {
                encoding = Some(ColumnEncoding::from_u32(payload[cursor + 1])?);
            }
            cursor += 2;
        }
        let mut coverage = None;
        let mut locality = None;
        if cursor < payload.len() {
            if cursor + 7 > payload.len() {
                return Err("payload: scan placement truncated".to_string());
            }
            if payload[cursor] != 0 {
                let start = ((payload[cursor + 2] as u64) << 32 | payload[cursor + 1] as u64) as i64;
                let end = ((payload[cursor + 4] as u64) << 32 | payload[cursor + 3] as u64) as i64;
                if start > end {
                    return Err("payload: coverage start is after end".to_string());
                }
                coverage = Some((start, end));
            }
            if payload[cursor + 5] != 0 {
                locality = Some(payload[cursor + 6]);
            }
            cursor += 7;
        }
        let mut deletion_vector = None;
        let mut retention_start = None;
        let mut tombstone_at = None;
        if cursor < payload.len() {
            if cursor + 9 > payload.len() {
                return Err("payload: scan retention tail truncated".to_string());
            }
            if payload[cursor] != 0 {
                deletion_vector = Some(
                    ((payload[cursor + 2] as u64) << 32) | payload[cursor + 1] as u64,
                );
            }
            if payload[cursor + 3] != 0 {
                retention_start = Some(
                    (((payload[cursor + 5] as u64) << 32) | payload[cursor + 4] as u64) as i64,
                );
            }
            if payload[cursor + 6] != 0 {
                tombstone_at = Some(
                    (((payload[cursor + 8] as u64) << 32) | payload[cursor + 7] as u64) as i64,
                );
            }
            cursor += 9;
        }
        if cursor != payload.len() {
            return Err("payload: scan spec has trailing words".to_string());
        }
        Ok(Self {
            table,
            index,
            keys,
            ranges,
            as_of,
            branch,
            engine,
            engine_payload,
            encoding,
            coverage,
            locality,
            deletion_vector,
            retention_start,
            tombstone_at,
        })
    }
}

fn bound_kind(bound: Bound) -> u32 {
    match bound {
        Bound::Unbounded => 0,
        Bound::Inclusive(_) => 1,
        Bound::Exclusive(_) => 2,
    }
}

fn bound_low(bound: Bound) -> u32 {
    match bound {
        Bound::Unbounded => 0,
        Bound::Inclusive(value) | Bound::Exclusive(value) => value as u64 as u32,
    }
}

fn bound_high(bound: Bound) -> u32 {
    match bound {
        Bound::Unbounded => 0,
        Bound::Inclusive(value) | Bound::Exclusive(value) => (value as u64 >> 32) as u32,
    }
}

fn decode_bound(kind: u32, low: u32, high: u32) -> Result<Bound, String> {
    match kind {
        0 => Ok(Bound::Unbounded),
        1 | 2 => {
            let value = ((high as u64) << 32 | low as u64) as i64;
            Ok(if kind == 1 {
                Bound::Inclusive(value)
            } else {
                Bound::Exclusive(value)
            })
        }
        other => Err(format!("payload: unknown bound kind {other}")),
    }
}
