//! H50: columnar encodings, nulls, zone maps, scan and corruption.

use dendro_ir::columnar::{ColumnarSegment, Encoding};
use dendro_ir::scalar::Value;

fn rows() -> Vec<Vec<Value>> {
    vec![
        vec![Value::Int(1), Value::Text("a".into())],
        vec![Value::Int(2), Value::Text("a".into())],
        vec![Value::Int(2), Value::Null],
        vec![Value::Int(4), Value::Text("b".into())],
    ]
}

#[test]
fn every_encoding_roundtrips() {
    for encoding in [Encoding::Plain, Encoding::Dictionary, Encoding::Rle] {
        let segment = ColumnarSegment::from_rows(&rows()).with_encoding(0, encoding);
        let decoded = ColumnarSegment::decode(&segment.encode()).expect("decode");
        assert_eq!(decoded.to_rows(), rows());
        assert_eq!(decoded.encodings[0], encoding);
    }
}

#[test]
fn zone_maps_capture_range_and_nulls() {
    let segment = ColumnarSegment::from_rows(&rows());
    assert_eq!(segment.zone_map(0), Some((1, 4, 0)));
    assert_eq!(segment.zone_map(1), None, "text has no numeric zone map");
}

#[test]
fn scan_uses_zone_map_and_matches_row_filter() {
    let segment = ColumnarSegment::from_rows(&rows());
    let matched = segment.scan(0, 2, 3);
    assert_eq!(matched.len(), 2);
    assert!(matched.iter().all(|row| row[0].as_i64().is_some_and(|value| (2..=3).contains(&value))));
    assert!(segment.scan(0, 10, 20).is_empty(), "zone map skips the block");
}

#[test]
fn a_corrupt_segment_is_rejected() {
    let mut bytes = ColumnarSegment::from_rows(&rows()).encode();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    let error = ColumnarSegment::decode(&bytes).expect_err("corrupt");
    assert!(error.contains("checksum"), "{error}");
}
