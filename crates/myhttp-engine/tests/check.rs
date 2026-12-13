use std::{path::Path, process::Command};

#[test]
fn diagnostic_reports_metadata_without_exposing_values() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../myhttp-core/tests/fixtures/workspace-v1.json");
    let output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(fixture)
        .args(["check", "request"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let message = String::from_utf8(output.stdout).unwrap();
    assert!(message.contains("PATCH · 3 cabeçalho(s)"));
    assert!(!message.contains("segredo-de-teste"));
    assert!(!message.contains("localhost"));
    assert!(!message.contains("João"));
}
