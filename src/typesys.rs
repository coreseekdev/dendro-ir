//! Type-system rules (H17): numeric promotion, comparability, nullability and
//! cast strength.  These are the rules verify and the optimizer may rely on.

use crate::meta::SqlType;
use crate::model::Type as IrType;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nullability {
    NonNull,
    Nullable,
    /// Introspection failed or the column is not visible; callers must not
    /// claim the value is non-null.
    Unknown,
}

impl Nullability {
    /// Result nullability of an expression over two inputs.
    pub fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Nullable, _) | (_, Self::Nullable) => Self::Nullable,
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            _ => Self::NonNull,
        }
    }

    pub fn is_non_null(self) -> bool {
        self == Self::NonNull
    }
}

/// Map the logical IR type onto the SQL lattice; None for opaque IR types
/// (rel/table/plan/token) that have no SQL representation.
pub fn from_model(ty: &IrType) -> Option<SqlType> {
    match ty {
        IrType::I64 => Some(SqlType::Int {
            bits: 64,
            signed: true,
        }),
        IrType::I32 => Some(SqlType::Int {
            bits: 32,
            signed: true,
        }),
        IrType::Bool => Some(SqlType::Bool),
        IrType::Text => Some(SqlType::Text {
            max: None,
            padded: false,
        }),
        IrType::Decimal { precision, scale } => Some(SqlType::Decimal {
            p: *precision,
            s: *scale,
        }),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

/// Result type of arithmetic, or None when the pair is not arithmetic.
pub fn arithmetic(op: ArithOp, left: &SqlType, right: &SqlType) -> Option<SqlType> {
    let _ = op;
    numeric_common(left, right)
}

fn numeric_common(left: &SqlType, right: &SqlType) -> Option<SqlType> {
    use SqlType::*;
    match (left, right) {
        (Float { bits: a }, Float { bits: b }) => Some(Float { bits: (*a).max(*b) }),
        (Float { bits }, Int { .. }) | (Int { .. }, Float { bits }) => Some(Float { bits: *bits }),
        (Decimal { p: ap, s: as_ }, Decimal { p: bp, s: bs }) => Some(Decimal {
            p: option_max(*ap, *bp),
            s: option_max(*as_, *bs),
        }),
        (Decimal { p, s }, Int { .. }) | (Int { .. }, Decimal { p, s }) => {
            Some(Decimal { p: *p, s: *s })
        }
        (Int { bits: a, signed: sa }, Int { bits: b, signed: sb }) => Some(Int {
            bits: (*a).max(*b),
            signed: *sa && *sb,
        }),
        _ => None,
    }
}

fn option_max<T: Ord + Copy>(left: Option<T>, right: Option<T>) -> Option<T> {
    match (left, right) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    }
}

/// Equality/order comparisons are allowed only within a type family.
pub fn comparable(left: &SqlType, right: &SqlType) -> bool {
    use SqlType::*;
    match (left, right) {
        (Bool, Bool) => true,
        (Int { .. }, Int { .. })
        | (Float { .. }, Float { .. })
        | (Decimal { .. }, Decimal { .. }) => true,
        (Int { .. }, Float { .. })
        | (Float { .. }, Int { .. })
        | (Int { .. }, Decimal { .. })
        | (Decimal { .. }, Int { .. })
        | (Float { .. }, Decimal { .. })
        | (Decimal { .. }, Float { .. }) => true,
        (Text { .. }, Text { .. }) | (Bytes { .. }, Bytes { .. }) => true,
        (Date, Date) | (Time { .. }, Time { .. }) => true,
        (Timestamp { .. }, Timestamp { .. }) => true,
        (Uuid, Uuid) | (Json { .. }, Json { .. }) => true,
        (Enum { name: a, .. }, Enum { name: b, .. }) => a == b,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastKind {
    /// Same type; no work.
    Exact,
    /// Safe without an explicit CAST in expressions.
    Implicit,
    /// Allowed only with an explicit CAST.
    Explicit,
    Forbidden,
}

/// Cast strength between two SQL types.
pub fn cast(from: &SqlType, to: &SqlType) -> CastKind {
    use SqlType::*;
    if from == to {
        return CastKind::Exact;
    }
    match (from, to) {
        (Int { bits: from_bits, .. }, Int { bits: to_bits, .. }) => {
            if to_bits >= from_bits {
                CastKind::Implicit
            } else {
                CastKind::Explicit
            }
        }
        (Int { .. }, Decimal { .. }) | (Int { .. }, Float { .. }) => CastKind::Implicit,
        (Float { .. }, Float { .. }) => CastKind::Implicit,
        (Decimal { .. }, Decimal { .. }) => CastKind::Implicit,
        (Decimal { .. }, Int { .. }) | (Float { .. }, Int { .. }) => CastKind::Explicit,
        (Decimal { .. }, Float { .. }) | (Float { .. }, Decimal { .. }) => CastKind::Explicit,
        (Text { .. }, Int { .. })
        | (Text { .. }, Float { .. })
        | (Text { .. }, Decimal { .. })
        | (Text { .. }, Date)
        | (Text { .. }, Timestamp { .. })
        | (Text { .. }, Uuid) => CastKind::Explicit,
        (Int { .. }, Text { .. })
        | (Float { .. }, Text { .. })
        | (Decimal { .. }, Text { .. })
        | (Date, Text { .. })
        | (Timestamp { .. }, Text { .. })
        | (Uuid, Text { .. }) => CastKind::Implicit,
        (Bool, Text { .. }) | (Text { .. }, Bool) => CastKind::Explicit,
        (Text { .. }, Text { .. }) | (Bytes { .. }, Bytes { .. }) => CastKind::Implicit,
        (Timestamp { .. }, Timestamp { .. }) | (Time { .. }, Time { .. }) => CastKind::Implicit,
        (Date, Timestamp { .. }) => CastKind::Implicit,
        (Timestamp { .. }, Date) => CastKind::Explicit,
        _ => CastKind::Forbidden,
    }
}

/// Collation identity; two text expressions may be compared without a
/// re-collation only when their collations agree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collation {
    pub name: String,
}

impl Collation {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }

    pub fn default_utf8() -> Self {
        Self::new("utf8_bin")
    }
}

pub fn text_comparable(left: &Collation, right: &Collation) -> bool {
    left.name == right.name
}
