use dendro_ir::bitcode::{BitcodeFragment, BitcodeOperator, BitcodeProgram, Opcode};
use dendro_ir::plan_cache::PlanCache;
use dendro_ir::plan_key::PlanKey;

fn program(payload: u32) -> BitcodeProgram {
    let mut program = BitcodeProgram::new();
    program.fragments.push(BitcodeFragment {
        id: 0,
        operators: vec![BitcodeOperator {
            id: 0,
            opcode: Opcode::Filter as u32,
            inputs: vec![],
            outputs: vec![],
            payload: vec![payload],
            scalars: vec![],
        }],
    });
    program
}

fn key(payload: u32) -> PlanKey {
    PlanKey::for_plan(&program(payload), "catalog-1", "main").unwrap()
}

#[test]
fn insert_then_hit() {
    let mut cache = PlanCache::new(2);
    cache.insert(key(1), program(1));
    assert_eq!(cache.len(), 1);
    assert!(cache.get(&key(1)).is_some());
    let stats = cache.stats();
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.misses, 0);
}

#[test]
fn unknown_key_misses() {
    let mut cache = PlanCache::new(2);
    cache.insert(key(1), program(1));
    assert!(cache.get(&key(2)).is_none());
    assert_eq!(cache.stats().misses, 1);
}

#[test]
fn lru_evicts_the_oldest_entry() {
    let mut cache = PlanCache::new(2);
    cache.insert(key(1), program(1));
    cache.insert(key(2), program(2));
    // Touch 1 so 2 becomes the least recently used entry.
    assert!(cache.get(&key(1)).is_some());
    cache.insert(key(3), program(3));
    assert_eq!(cache.len(), 2);
    assert!(cache.get(&key(1)).is_some(), "1 was refreshed");
    assert!(cache.get(&key(2)).is_none(), "2 was evicted");
    assert!(cache.get(&key(3)).is_some());
    assert_eq!(cache.stats().evictions, 1);
}

#[test]
fn catalog_version_change_misses_and_clear_drops_everything() {
    let mut cache = PlanCache::new(4);
    cache.insert(key(1), program(1));
    let bumped = PlanKey::for_plan(&program(1), "catalog-2", "main").unwrap();
    assert!(cache.get(&bumped).is_none(), "same plan bytes, new catalog");
    cache.clear();
    assert!(cache.is_empty());
}

#[test]
fn zero_capacity_cache_stores_nothing() {
    let mut cache = PlanCache::new(0);
    cache.insert(key(1), program(1));
    assert!(cache.is_empty());
    assert!(cache.get(&key(1)).is_none());
}
