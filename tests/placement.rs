use dendro_ir::payload::ScanSpec;

#[test]
fn coverage_and_locality_round_trip() {
    let spec = ScanSpec::new(1).with_coverage(-5, 42).with_locality(3);
    let decoded = ScanSpec::decode(&spec.encode()).unwrap();
    assert_eq!(decoded.coverage, Some((-5, 42)));
    assert_eq!(decoded.locality, Some(3));
    assert_eq!(decoded, spec);
}

#[test]
fn inverted_coverage_is_rejected() {
    let spec = ScanSpec::new(1).with_coverage(10, 5);
    let error = ScanSpec::decode(&spec.encode()).expect_err("start after end");
    assert!(error.contains("coverage"), "{error}");
}

#[test]
fn legacy_payload_without_placement_decodes() {
    // Base + snapshot block + empty engine block + empty encoding block.
    let payload = vec![1, u32::MAX, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let decoded = ScanSpec::decode(&payload).unwrap();
    assert_eq!(decoded.coverage, None);
    assert_eq!(decoded.locality, None);
    assert_eq!(decoded.keys, vec![0]);
    assert_eq!(decoded.tombstone_at, None);
}
