use std::fs;
use std::process::Command;

use myhttp_core::Workspace;

#[test]
fn import_command_creates_workspace_without_printing_credentials() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("environment.json");
    let destination = directory.path().join("myhttp.json");
    fs::write(
        &source,
        br#"{"name":"Ambiente de teste","values":[{"key":"token","value":"sintetico-nao-imprimir"}]}"#,
    )
    .unwrap();

    let import = || {
        Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
            .arg("--workspace")
            .arg(&destination)
            .arg("import-postman")
            .arg(&source)
            .output()
            .unwrap()
    };

    let output = import();
    assert!(output.status.success());
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("sintetico-nao-imprimir"));
    }
    let workspace = Workspace::load(&destination).unwrap();
    let environment = &workspace.environments[0];
    assert_eq!(environment.variables["token"], "sintetico-nao-imprimir");
    assert_eq!(workspace.active_environment, environment.id);

    let output = import();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("já existe"));
}
