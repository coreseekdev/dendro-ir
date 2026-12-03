//! Golden bytes for the bitcode container.
//!
//! Any change to the encoding (record layout, abbreviation shape, ordering)
//! must show up here as a diff, so format changes are explicit rather than
//! silent.  Regenerate with `UPDATE_GOLDEN=1 cargo test --test golden`.

use std::fs;
use std::path::Path;

use dendro_ir::scalar::{CompareOp, ScalarProgram, ScalarStep, Value};
use dendro_ir::bitcode::{
    decode, encode, BitcodeAnnotation, BitcodeFragment, BitcodeOperator, BitcodeProgram, Opcode,
    PortRefRecord,
};

fn program() -> BitcodeProgram {
    let mut program = BitcodeProgram::new();
    program.fragments.push(BitcodeFragment {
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
                payload: vec![7, 1, 0],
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
                scalars: vec![0],
            },
        ],
    });
    program.scalar_programs.push(ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Const(Value::Int(0)),
        ScalarStep::Compare(CompareOp::Gt),
        ScalarStep::Return,
    ]));
    program.annotations.push(BitcodeAnnotation {
        key: "plan".to_string(),
        value: "golden".to_string(),
    });
    program
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[test]
fn golden_bytes_are_stable() {
    let program = program();
    let bytes = encode(&program).unwrap();
    let actual = hex(&bytes);
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/sample.hex");

    if std::env::var("UPDATE_GOLDEN").is_ok() {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, &actual).unwrap();
        return;
    }

    let expected = fs::read_to_string(&path).expect("tests/golden/sample.hex is missing");
    assert_eq!(actual.trim(), expected.trim(), "encoding changed");
    assert_eq!(decode(&bytes).unwrap(), program, "golden must decode");
}
