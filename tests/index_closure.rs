//! H44: base+delta lookups, compaction and atomic publish.

use std::collections::{BTreeMap, BTreeSet};

use dendro_ir::index_file::IndexFile;
use dendro_ir::index_store::IndexStore;

fn base() -> IndexFile {
    let mut entries = BTreeMap::new();
    entries.insert("a".to_string(), BTreeSet::from([1]));
    entries.insert("b".to_string(), BTreeSet::from([2]));
    IndexFile::build("idx", false, vec!["k".into()], entries, 4)
}

#[test]
fn delta_overlays_the_base_and_tombstones_hide_rows() {
    let mut store = IndexStore::from_base(base());
    assert_eq!(store.lookup("b"), vec![2]);
    store.insert("c", 3);
    store.delete("a", 1);
    assert!(store.lookup("a").is_empty());
    assert_eq!(store.lookup("b"), vec![2]);
    assert_eq!(store.lookup("c"), vec![3]);

    store.insert("a", 1);
    assert_eq!(store.lookup("a"), vec![1], "reinsert clears the tombstone");
}

#[test]
fn compaction_merges_delta_and_publish_swaps_the_base() {
    let mut store = IndexStore::from_base(base());
    store.insert("b", 20);
    store.delete("a", 1);
    let compacted = store.compact(8);
    assert_eq!(compacted.lookup("b"), vec![2, 20]);
    assert!(compacted.lookup("a").is_empty());
    assert_eq!(store.version(), 1, "not visible before publish");

    let previous = store.publish(compacted).expect("old base");
    assert_eq!(store.version(), 2);
    assert_eq!(store.lookup("b"), vec![2, 20]);
    assert!(store.lookup("a").is_empty());
    assert_eq!(previous.lookup("a"), vec![1], "old version is returned for GC");
}

#[test]
fn a_published_file_can_seed_a_new_store() {
    let mut store = IndexStore::new();
    store.insert("x", 9);
    let file = store.compact(4);
    store.publish(file.clone());
    let reopened = IndexStore::from_base(file);
    assert_eq!(reopened.lookup("x"), vec![9]);
}
