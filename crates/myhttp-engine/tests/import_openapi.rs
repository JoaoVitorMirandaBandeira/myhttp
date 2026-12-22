use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use myhttp_core::{MAX_OPENAPI_BYTES, Workspace};

const DOCUMENT: &str = r##"openapi: 3.0.3
servers:
  - url: https://ana:sintetico-senha@api.test
paths:
  /a:
    get:
      security:
        - chave: []
      parameters:
        - name: X-API-Key
          in: header
          example: sintetico-chave
        - $ref: "http://127.0.0.1:9/sintetico-remoto.json#/P"
  /b:
    $ref: "outro.yaml#/b"
components:
  securitySchemes:
    chave:
      type: apiKey
      in: header
      name: X-API-Key
"##;

fn import(source: &Path, destination: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(destination)
        .arg("import-openapi")
        .arg(source)
        .output()
        .unwrap()
}

#[test]
fn import_reports_each_operation_without_printing_credentials_or_urls() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("api.yaml");
    let destination = directory.path().join("myhttp.json");
    fs::write(&source, DOCUMENT).unwrap();

    let output = import(&source, &destination);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("0 importada(s), 1 incompleta(s), 1 ignorada(s)"));
    assert!(stdout.contains("Incompleta: GET /a - "));
    assert!(stdout.contains("Ignorada: /b - "));
    assert!(stdout.contains("remota"));
    assert!(!stdout.contains("sintetico"));
    assert!(
        !fs::read_to_string(&destination)
            .unwrap()
            .contains("sintetico")
    );

    let workspace = Workspace::load(&destination).unwrap();
    assert_eq!(workspace.collections[0].requests.len(), 1);

    let before = fs::read(&destination).unwrap();
    let output = import(&source, &destination);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("já existe"));
    assert_eq!(fs::read(&destination).unwrap(), before);
}

#[test]
fn invalid_or_oversized_documents_create_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("api.json");
    let destination = directory.path().join("myhttp.json");

    for (content, message) in [
        (b"{\"swagger\": \"2.0\"}".to_vec(), "2.0"),
        (vec![b' '; MAX_OPENAPI_BYTES + 1], "limite de 8 MiB"),
    ] {
        fs::write(&source, content).unwrap();
        let output = import(&source, &destination);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(message));
        assert!(!destination.exists());
    }
}

#[cfg(unix)]
#[test]
fn import_never_overwrites_a_symbolic_link() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("api.json");
    let destination = directory.path().join("myhttp.json");
    let target = directory.path().join("target.json");
    fs::write(&source, br#"{"openapi": "3.1.0"}"#).unwrap();
    std::os::unix::fs::symlink(&target, &destination).unwrap();

    assert!(!import(&source, &destination).status.success());
    assert_eq!(destination.read_link().unwrap(), target);
    assert!(!target.exists());
}
