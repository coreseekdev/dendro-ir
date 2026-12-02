use dendro_ir::bitcode::{
    decode, encode, encode_unabbreviated, BitcodeFragment, BitcodeOperator, BitcodeProgram, Opcode,
    PortRefRecord,
};

fn program(operators: u32) -> BitcodeProgram {
    let mut fragment = BitcodeFragment {
        id: 0,
        operators: Vec::new(),
    };
    for id in 0..operators {
        fragment.operators.push(BitcodeOperator {
            id,
            opcode: if id == 0 {
                Opcode::SourceCurrentPoint as u32
            } else {
                Opcode::Filter as u32
            },
            inputs: if id == 0 {
                Vec::new()
            } else {
                vec![PortRefRecord {
                    operator: id - 1,
                    port: 0,
                }]
            },
            outputs: vec![PortRefRecord {
                operator: id,
                port: 0,
            }],
            payload: vec![id, 7, 11, 13],
            scalars: Vec::new(),
        });
    }
    let mut program = BitcodeProgram::new();
    program.fragments.push(fragment);
    program
}

#[test]
fn abbreviations_shrink_the_container_and_stay_decodable() {
    let program = program(40);
    let compact = encode(&program).unwrap();
    let plain = encode_unabbreviated(&program).unwrap();
    assert!(
        compact.len() < plain.len(),
        "compact={} plain={}",
        compact.len(),
        plain.len()
    );
    assert_eq!(decode(&compact).unwrap(), program);
    assert_eq!(decode(&plain).unwrap(), program);
}
