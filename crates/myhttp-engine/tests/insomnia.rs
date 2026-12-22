use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use myhttp_core::{AuthType, Workspace};

const FIXTURE: &[u8] = include_bytes!("../../myhttp-core/tests/fixtures/insomnia-v4.json");

fn engine(workspace: &Path, args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(workspace)
        .args(args)
        .output()
        .unwrap()
}

fn import(source: &Path, destination: &Path) -> Output {
    engine(destination, &["import-insomnia".as_ref(), source.as_ref()])
}

#[test]
fn import_command_reports_without_credentials_and_never_overwrites() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("insomnia.json");
    let destination = directory.path().join("myhttp.json");
    fs::write(&source, FIXTURE).unwrap();

    let output = import(&source, &destination);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    for line in [
        "Importação concluída: 1 coleção(ões), 9 requisição(ões), 2 ambiente(s).",
        "Aviso: Pasta \"Pedidos / Admin\": Scripts não são importados nem executados.",
        "Aviso: Requisição \"Modelo\": Tags {% %} não são executadas: ficaram como texto.",
    ] {
        assert!(stdout.contains(line), "{stdout}");
    }
    assert!(!stdout.contains("SEGREDO"));
    assert!(!stdout.contains("SCRIPT-"));
    let before = fs::read(&destination).unwrap();
    assert_eq!(
        Workspace::load(&destination).unwrap().active_environment,
        ""
    );

    let output = import(&source, &destination);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("já existe"));
    assert_eq!(fs::read(&destination).unwrap(), before);
}

#[test]
fn export_command_strips_credentials_and_can_be_imported_again() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("insomnia.json");
    let original = directory.path().join("myhttp.json");
    let exported = directory.path().join("exportado.json");
    let again = directory.path().join("de-volta.json");
    fs::write(&source, FIXTURE).unwrap();
    assert!(import(&source, &original).status.success());

    // Uma senha literal na pasta, como quem não usa variáveis.
    let mut workspace = Workspace::load(&original).unwrap();
    let folder = &mut workspace.collections[0].folders[1];
    folder.auth_type = AuthType::Basic;
    folder.auth_name = "usuario-literal".into();
    folder.auth_value = "SEGREDO-literal".into();
    workspace.save(&original).unwrap();
    let before = fs::read(&original).unwrap();

    let output = engine(&original, &["export-insomnia".as_ref()]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stdout.contains("SEGREDO"), "{stdout}");
    assert!(!stderr.contains("SEGREDO"), "{stderr}");
    assert!(stderr.contains("Perda: valores sensíveis removidos: "));
    assert!(stderr.contains("Perda: Há tags {% %}"));
    assert_eq!(fs::read(&original).unwrap(), before);

    fs::write(&exported, stdout).unwrap();
    assert!(import(&exported, &again).status.success());
    let again = Workspace::load(&again).unwrap();
    let collection = &again.collections[0];
    assert_eq!(collection.name, "Loja sintética");
    assert_eq!(collection.folders[1].path, "Pedidos / Admin");
    assert_eq!(collection.folders[1].auth_type, AuthType::Basic);
    assert_eq!(collection.folders[1].auth_name, "usuario-literal");
    assert_eq!(collection.folders[1].auth_value, "");
    assert_eq!(again.environments.len(), 2);
}

#[test]
fn version_5_is_refused_with_guidance() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("insomnia.yaml");
    let destination = directory.path().join("myhttp.json");
    fs::write(&source, "type: collection.insomnia.rest/5.0\n").unwrap();

    let output = import(&source, &destination);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("JSON v4"));
    assert!(!destination.exists());
}
