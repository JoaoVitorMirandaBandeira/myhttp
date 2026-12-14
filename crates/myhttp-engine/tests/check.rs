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

#[test]
fn migrate_command_creates_a_backup_and_check_accepts_v2() {
    let fixture = include_bytes!("../../myhttp-core/tests/fixtures/workspace-v1.json");
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace.json");
    std::fs::write(&workspace, fixture).unwrap();
    let engine = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
            .arg("--workspace")
            .arg(&workspace)
            .args(args)
            .output()
            .unwrap()
    };

    let output = engine(&["migrate"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("migrado para v2"));
    assert_eq!(
        std::fs::read(directory.path().join("workspace.json.v1.bak")).unwrap(),
        fixture
    );
    let output = engine(&["check", "request"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("PATCH · 3 cabeçalho(s)"));
}
