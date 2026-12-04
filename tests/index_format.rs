//! H39: index file roundtrip, block boundaries, corruption and parallel build.

use std::collections::{BTreeMap, BTreeSet};

use dendro_ir::index_file::{build_parallel, IndexFile};

fn sample() -> BTreeMap<String, BTreeSet<i64>> {
    let mut map = BTreeMap::new();
    for key in 0..100 {
        let name = format!("key-{key:03}");
        let mut rows = BTreeSet::new();
        rows.insert(key);
        rows.insert(key + 1_000);
        map.insert(name, rows);
    }
    map
}

#[test]
fn index_file_roundtrips_blocks_and_lookups() {
    let index = IndexFile::build("email", true, vec!["email".into()], sample(), 7);
    let bytes = index.encode();
    let decoded = IndexFile::decode(&bytes).expect("decode");
    assert_eq!(decoded.name, "email");
    assert!(decoded.unique);
    assert_eq!(decoded.entries(), index.entries());
    assert_eq!(decoded.lookup("key-042"), vec![42, 1_042]);
    assert!(decoded.lookup("missing").is_empty());
    let range = decoded.range(Some("key-010"), Some("key-011"));
    assert_eq!(range.len(), 2);
    assert_eq!(range[0].0, "key-010");
}

#[test]
fn a_corrupt_checksum_is_rejected() {
    let mut bytes = IndexFile::build("email", false, vec!["email".into()], sample(), 7).encode();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    let error = IndexFile::decode(&bytes).expect_err("corrupt");
    assert!(error.contains("checksum"), "{error}");
}

#[test]
fn parallel_build_matches_serial_and_merges_duplicate_keys() {
    let mut entries: Vec<(String, Vec<i64>)> = Vec::new();
    for key in 0..64 {
        entries.push((format!("k{key:02}"), vec![key as i64]));
    }
    entries.push(("k00".into(), vec![999]));
    let parallel = build_parallel("idx", false, vec!["c".into()], entries.clone(), 4, 5);
    let mut serial_map: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    for (key, rows) in entries {
        serial_map.entry(key).or_default().extend(rows);
    }
    let serial = IndexFile::build("idx", false, vec!["c".into()], serial_map, 5);
    assert_eq!(parallel.entries(), serial.entries());
    assert_eq!(parallel.lookup("k00"), vec![0, 999]);
}

#[test]
fn a_single_block_still_roundtrips() {
    let index = IndexFile::build("tiny", false, vec![], sample(), 10_000);
    let decoded = IndexFile::decode(&index.encode()).expect("decode");
    assert_eq!(decoded.entries(), index.entries());
}
