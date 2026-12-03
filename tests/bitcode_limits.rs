use dendro_ir::bitcode::{BitcodeFragment, BitcodeLimits, BitcodeProgram};

#[test]
fn signatures_detect_tampering() {
    use dendro_ir::bitcode::{signature, verify_signature};

    let mut program = BitcodeProgram::new();
    let sig = signature(&program, b"key").unwrap();
    verify_signature(&program, b"key", sig).expect("valid signature");
    assert!(verify_signature(&program, b"other", sig).is_err());

    program.fragments.push(BitcodeFragment {
        id: 0,
        operators: Vec::new(),
    });
    assert!(verify_signature(&program, b"key", sig).is_err(), "tampered program");
}

#[test]
fn bitcode_limits_reject_oversized_programs() {
    let mut program = BitcodeProgram::new();
    assert!(program.check_limits(&BitcodeLimits::default()).is_ok());
    program.fragments.push(BitcodeFragment {
        id: 0,
        operators: Vec::new(),
    });

    let no_fragments = BitcodeLimits {
        max_fragments: 0,
        ..BitcodeLimits::default()
    };
    assert!(program.check_limits(&no_fragments).is_err());

    let no_bytes = BitcodeLimits {
        max_bytes: 1,
        ..BitcodeLimits::default()
    };
    assert!(program.check_limits(&no_bytes).is_err());
    assert!(program.check_limits(&BitcodeLimits::default()).is_ok());
}
