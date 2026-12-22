use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use myhttp_core::Workspace;

fn engine(workspace: &Path, command: &str, directory: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(workspace)
        .arg(command)
        .arg(directory)
        .output()
        .unwrap()
}

fn all_text(directory: &Path) -> String {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                all_text(&path)
            } else {
                fs::read_to_string(path).unwrap()
            }
        })
        .collect()
}

#[test]
fn commands_export_without_credentials_and_import_into_a_new_workspace() {
    let temporary = tempfile::tempdir().unwrap();
    let source = temporary.path().join("workspace.json");
    let backup = temporary.path().join("workspace.json.v1.bak");
    let exported = temporary.path().join("colecoes");
    let destination = temporary.path().join("novo.json");
    let original = br#"{"version":1,"collections":[{"id":"c","name":"API",
        "variables":{"token":"sintetico-variavel"},"requests":[{"id":"r","name":"Ler",
        "method":"GET","url":"http://u:sintetico-url@127.0.0.1:9","headers":"Authorization: Bearer sintetico-header\nX-Ref: myhttp-secret://env/REF_X",
        "params":"","body_type":"Nenhum","body":"","auth_type":"Bearer","auth_name":"",
        "auth_value":"myhttp-secret://env/REF_Y","folder":""}]}],"environments":[],
        "drafts":[{"id":"d","title":"sintetico-rascunho"}]}"#;
    fs::write(&source, original).unwrap();
    fs::write(&backup, "backup").unwrap();

    let output = engine(&source, "export-files", &exported);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("removido"));
    assert!(!stdout.contains("sintetico"));
    let text = all_text(&exported);
    assert!(!text.contains("sintetico"), "{text}");
    assert!(text.contains("myhttp-secret://env/REF_X"));
    assert!(text.contains("myhttp-secret://env/REF_Y"));

    let output = engine(&destination, "import-files", &exported);
    assert!(output.status.success(), "{output:?}");
    let workspace = Workspace::load(&destination).unwrap();
    assert_eq!(workspace.collections[0].requests[0].id, "r");
    assert_eq!(
        workspace.collections[0].requests[0].auth_value,
        "myhttp-secret://env/REF_Y"
    );

    // Um destino existente, inclusive a origem, nunca é substituído.
    let imported = fs::read(&destination).unwrap();
    for existing in [&destination, &source] {
        let output = engine(existing, "import-files", &exported);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("já existe"));
    }
    assert_eq!(fs::read(&destination).unwrap(), imported);
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&backup).unwrap(), b"backup");

    fs::write(exported.join("colecoes/API/Ler.json"), "<<<<<<< HEAD\n").unwrap();
    let partial = temporary.path().join("parcial.json");
    let output = engine(&partial, "import-files", &exported);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("colecoes/API/Ler.json"));
    assert!(!partial.exists());
}
