use dendro_ir::bitcode::{
    decode, encode, BitcodeFragment, BitcodeOperator, BitcodeProgram, Opcode, PortRefRecord,
    FORMAT_VERSION, ISA_VERSION, MAGIC,
};

fn sample_program() -> BitcodeProgram {
    BitcodeProgram {
        format_version: FORMAT_VERSION,
        isa_version: ISA_VERSION,
        fragments: vec![
            BitcodeFragment {
                id: 0,
                operators: vec![
                    BitcodeOperator {
                        id: 0,
                        opcode: Opcode::SourceCurrentPoint as u32,
                        inputs: vec![],
                        outputs: vec![PortRefRecord {
                            operator: 0,
                            port: 0,
                        }],
                        payload: vec![],
                    },
                    BitcodeOperator {
                        id: 1,
                        opcode: Opcode::Filter as u32,
                        inputs: vec![PortRefRecord {
                            operator: 0,
                            port: 0,
                        }],
                        outputs: vec![PortRefRecord {
                            operator: 1,
                            port: 0,
                        }],
                        payload: vec![],
                    },
                    BitcodeOperator {
                        id: 2,
                        opcode: Opcode::SinkResult as u32,
                        inputs: vec![PortRefRecord {
                            operator: 1,
                            port: 0,
                        }],
                        outputs: vec![],
                        payload: vec![],
                    },
                ],
            },
            BitcodeFragment {
                id: 1,
                operators: vec![BitcodeOperator {
                    id: 0,
                    opcode: Opcode::SourceRemoteScan as u32,
                    inputs: vec![],
                    outputs: vec![PortRefRecord {
                        operator: 0,
                        port: 0,
                    }],
                    payload: vec![],
                }],
            },
        ],
    }
}

#[test]
fn bitcode_round_trips() {
    let program = sample_program();
    let bytes = encode(&program).expect("encode");
    assert_eq!(&bytes[..4], &MAGIC);
    let decoded = decode(&bytes).expect("decode");
    assert_eq!(decoded, program);
    decoded.validate().unwrap();
}

#[test]
fn encoding_is_deterministic() {
    let program = sample_program();
    assert_eq!(encode(&program).unwrap(), encode(&program).unwrap());
}

#[test]
fn bad_magic_is_rejected() {
    assert!(decode(b"not a bitcode").is_err());
}

#[test]
fn unsupported_version_is_rejected() {
    let mut program = sample_program();
    program.format_version = 99;
    let bytes = encode(&program).unwrap();
    assert!(decode(&bytes).is_err());
}

#[test]
fn forward_operator_reference_is_rejected() {
    let mut program = sample_program();
    program.fragments[0].operators[0].inputs = vec![PortRefRecord {
        operator: 1,
        port: 0,
    }];
    assert!(encode(&program).is_err());
}

#[test]
fn unknown_opcode_is_rejected() {
    let mut program = sample_program();
    program.fragments[0].operators[0].opcode = 9999;
    assert!(encode(&program).is_err());
}
