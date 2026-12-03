//! H17: numeric promotion, comparability, cast strength and nullability.

use dendro_ir::meta::SqlType;
use dendro_ir::typesys::{
    arithmetic, cast, comparable, text_comparable, ArithOp, CastKind, Collation, Nullability,
};

fn int(bits: u8, signed: bool) -> SqlType {
    SqlType::Int { bits, signed }
}

fn text() -> SqlType {
    SqlType::Text {
        max: None,
        padded: false,
    }
}

#[test]
fn integer_promotion_widens_and_drops_signedness() {
    assert_eq!(
        arithmetic(ArithOp::Add, &int(32, true), &int(64, true)),
        Some(int(64, true))
    );
    assert_eq!(
        arithmetic(ArithOp::Mul, &int(32, true), &int(64, false)),
        Some(int(64, false)),
        "unsigned wins as soon as either side is unsigned"
    );
    assert_eq!(
        arithmetic(ArithOp::Div, &int(64, true), &text()),
        None
    );
}

#[test]
fn decimals_keep_scale_and_integers_promote_into_them() {
    let decimal = SqlType::Decimal {
        p: Some(18),
        s: Some(4),
    };
    assert_eq!(arithmetic(ArithOp::Add, &int(64, true), &decimal), Some(decimal.clone()));
    let wider = SqlType::Decimal {
        p: Some(20),
        s: Some(6),
    };
    assert_eq!(
        arithmetic(ArithOp::Add, &decimal, &wider),
        Some(SqlType::Decimal {
            p: Some(20),
            s: Some(6),
        })
    );
}

#[test]
fn comparability_follows_type_families() {
    assert!(comparable(&int(32, true), &SqlType::Float { bits: 64 }));
    assert!(comparable(&text(), &text()));
    assert!(!comparable(&text(), &int(64, true)));
    assert!(comparable(
        &SqlType::Enum {
            name: Some("status".to_string()),
            values: vec!["a".to_string()]
        },
        &SqlType::Enum {
            name: Some("status".to_string()),
            values: vec!["a".to_string(), "b".to_string()]
        }
    ));
    assert!(!comparable(
        &SqlType::Enum {
            name: Some("a".to_string()),
            values: vec![]
        },
        &SqlType::Enum {
            name: Some("b".to_string()),
            values: vec![]
        }
    ));
}

#[test]
fn cast_strength_separates_implicit_and_explicit() {
    assert_eq!(cast(&int(32, true), &int(64, true)), CastKind::Implicit);
    assert_eq!(
        cast(&int(64, true), &SqlType::Decimal { p: None, s: None }),
        CastKind::Implicit
    );
    assert_eq!(
        cast(&SqlType::Decimal { p: Some(10), s: Some(2) }, &int(64, true)),
        CastKind::Explicit
    );
    assert_eq!(cast(&text(), &int(64, true)), CastKind::Explicit);
    assert_eq!(cast(&int(64, true), &text()), CastKind::Implicit);
    assert_eq!(cast(&SqlType::Bool, &text()), CastKind::Explicit);
    assert_eq!(cast(&SqlType::Bool, &int(64, true)), CastKind::Forbidden);
}

#[test]
fn nullability_and_collation_propagate() {
    assert_eq!(Nullability::NonNull.combine(Nullability::NonNull), Nullability::NonNull);
    assert_eq!(Nullability::NonNull.combine(Nullability::Nullable), Nullability::Nullable);
    assert_eq!(Nullability::Unknown.combine(Nullability::NonNull), Nullability::Unknown);
    assert_eq!(Nullability::Unknown.combine(Nullability::Nullable), Nullability::Nullable);

    let a = Collation::default_utf8();
    let b = Collation::new("utf8_bin");
    assert!(text_comparable(&a, &b));
    assert!(!text_comparable(&a, &Collation::new("en_US")));
}
