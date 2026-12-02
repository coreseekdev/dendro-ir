use std::fs;
use std::process::Command;

use dendro_ir::bitcode::{encode, BitcodeFragment, BitcodeOperator, BitcodeProgram, Opcode};

#[test]
fn llvm_bcanalyzer_accepts_v0_container() {
    if Command::new("llvm-bcanalyzer")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping: llvm-bcanalyzer not found");
        return;
    }
    let program = BitcodeProgram {
        fragments: vec![BitcodeFragment {
            id: 0,
            operators: vec![BitcodeOperator {
                id: 0,
                opcode: Opcode::SourceCurrentPoint as u32,
                inputs: vec![],
                outputs: vec![],
                payload: vec![],
                scalars: vec![],
            }],
        }],
        ..BitcodeProgram::new()
    };
    let bytes = encode(&program).unwrap();
    let path = std::env::temp_dir().join(format!("dendro-ir-bcanalyzer-{}.bc", std::process::id()));
    fs::write(&path, &bytes).unwrap();
    let output = Command::new("llvm-bcanalyzer")
        .arg("-dump")
        .arg(&path)
        .output()
        .unwrap();
    let _ = fs::remove_file(&path);
    assert!(
        output.status.success(),
        "bcanalyzer failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
