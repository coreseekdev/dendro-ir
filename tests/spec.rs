//! Keeps `spec/htap-ir.allium` honest: it must parse with no errors or warnings.
//!
//! Skipped when the `allium` CLI is not installed, mirroring the bcanalyzer test.

use std::process::Command;

#[test]
fn spec_checks_clean() {
    let output = Command::new("allium")
        .args(["check", "spec/htap-ir.allium"])
        .output();
    let Ok(output) = output else {
        eprintln!("skipping: allium not found");
        return;
    };
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        !text.contains("\"severity\": \"error\""),
        "allium reported errors: {text}"
    );
    assert!(
        !text.contains("\"severity\": \"warning\""),
        "allium reported warnings: {text}"
    );
}

#[test]
fn spec_has_no_analyse_findings() {
    let output = Command::new("allium")
        .args(["analyse", "spec/htap-ir.allium"])
        .output();
    let Ok(output) = output else {
        eprintln!("skipping: allium not found");
        return;
    };
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        text.contains("\"findings\": []"),
        "allium analyse findings: {text}"
    );
}
