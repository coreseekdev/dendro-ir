use dendro_ir::bitcode::{
    decode, encode, BitcodeFragment, BitcodeOperator, BitcodeProgram, Opcode, PortRefRecord,
    FORMAT_VERSION, ISA_VERSION, MAGIC,
};

fn sample_program() -> BitcodeProgram {
    BitcodeProgram {
        format_version: FORMAT_VERSION,
        isa_version: ISA_VERSION,
        scalar_programs: vec![],
        exchanges: vec![],
        annotations: vec![],
        metadata: None,
        policies: vec![],
        record_schema: dendro_ir::bitcode::default_record_schema(),
        columns: Vec::new(),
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
                        scalars: vec![],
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
                        scalars: vec![],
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
                        scalars: vec![],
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
                    scalars: vec![],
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

#[test]
fn scalar_programs_round_trip() {
    use dendro_ir::scalar::{CompareOp, ScalarProgram, ScalarStep, Value};

    let mut program = sample_program();
    program.scalar_programs.push(
        ScalarProgram::new(vec![
            ScalarStep::Column(0),
            ScalarStep::Const(Value::Int(10)),
            ScalarStep::Compare(CompareOp::Gt),
            ScalarStep::Return,
        ])
        .with_param_slots(vec![0, 2]),
    );
    program.fragments[0].operators[0].scalars = vec![0];

    let bytes = encode(&program).unwrap();
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded, program);
}

#[test]
fn metadata_annotations_and_policies_round_trip() {
    use dendro_ir::bitcode::{BitcodeAnnotation, BitcodeMetadata, BitcodePolicy};

    let mut program = sample_program();
    program.metadata = Some(BitcodeMetadata {
        catalog_version: "catalog-1".to_string(),
        stats_version: "stats-1".to_string(),
        plan_hash: "0xabc".to_string(),
    });
    program.annotations.push(BitcodeAnnotation {
        key: "snapshot".to_string(),
        value: "42".to_string(),
    });
    program.policies.push(BitcodePolicy {
        policy_id: 7,
        table: "orders".to_string(),
        command: 0,
        permissive: true,
        uses_barrier: true,
        catalog_version: "catalog-1".to_string(),
        using_scalar: None,
        check_scalar: None,
        roles: vec!["tenant".to_string()],
        members: vec![7],
    });

    let bytes = encode(&program).unwrap();
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded, program);
}

#[test]
fn abbreviations_shrink_the_stream() {
    use dendro_ir::bitcode::encode_unabbreviated;

    let mut program = BitcodeProgram::new();
    program.fragments.push(BitcodeFragment {
        id: 0,
        operators: (0..64u32)
            .map(|index| BitcodeOperator {
                id: index,
                opcode: Opcode::Filter as u32,
                inputs: if index == 0 {
                    Vec::new()
                } else {
                    vec![PortRefRecord {
                        operator: index - 1,
                        port: 0,
                    }]
                },
                outputs: vec![PortRefRecord {
                    operator: index,
                    port: 0,
                }],
                payload: vec![index],
                scalars: Vec::new(),
            })
            .collect(),
    });

    let abbreviated = encode(&program).unwrap();
    let plain = encode_unabbreviated(&program).unwrap();
    assert!(
        abbreviated.len() < plain.len(),
        "abbreviated {} bytes vs plain {}",
        abbreviated.len(),
        plain.len()
    );
    assert_eq!(decode(&abbreviated).unwrap(), program);
    assert_eq!(decode(&plain).unwrap(), program);
}


#[test]
fn record_schema_travels_with_the_file() {
    let program = sample_program();
    let bytes = encode(&program).unwrap();
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded.record_schema, dendro_ir::bitcode::default_record_schema());

    let operator_fields = decoded
        .record_schema
        .values()
        .find(|fields| fields.iter().any(|field| field == "opcode"))
        .expect("operator record schema");
    assert!(operator_fields.iter().any(|field| field == "payload"));
    assert!(operator_fields.iter().any(|field| field == "scalars"));
}
