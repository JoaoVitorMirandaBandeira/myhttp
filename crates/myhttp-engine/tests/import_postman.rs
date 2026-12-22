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

#[test]
fn import_reports_generic_warnings_and_ignores_external_references() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("collection.json");
    let destination = directory.path().join("myhttp.json");
    let document = br#"{
      "info": {"schema":"file:///nonexistent/postman-schema"},
      "item": [{
        "request": {
          "method":"POST",
          "url":"http://127.0.0.1:9",
          "header":[
            {"key":"X-Allowed","value":"clean"},
            {"key":"X-Untrusted","value":"a\r\nX-Injected: b"}
          ],
          "body":{"mode":"file","file":{"src":"/nonexistent/postman-body"}},
          "auth":{"type":"sintetico-modo-nao-imprimir"}
        }
      }]
    }"#;
    let mut with_bom = b"\xef\xbb\xbf".to_vec();
    with_bom.extend_from_slice(document);
    fs::write(&source, with_bom).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(&destination)
        .arg("import-postman")
        .arg(&source)
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Corpo incompatível"));
    assert!(stdout.contains("Autenticação incompatível"));
    assert!(stdout.contains("Campo incompatível com a edição em linhas"));
    assert!(!stdout.contains("nao-imprimir"));
    assert!(!stdout.contains("/nonexistent"));
    assert!(output.stderr.is_empty());

    let workspace = Workspace::load(&destination).unwrap();
    let request = workspace
        .prepare(&workspace.collections[0].requests[0].id)
        .unwrap();
    assert!(request.body.is_none());
    assert_eq!(request.headers.len(), 1);
    assert_eq!(request.headers[0].0.as_str(), "x-allowed");
}

#[test]
fn import_reports_each_item_without_printing_credentials() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("collection.json");
    let destination = directory.path().join("myhttp.json");
    fs::write(
        &source,
        include_bytes!("../../myhttp-core/tests/fixtures/postman-colecao.json"),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(&destination)
        .arg("import-postman")
        .arg(&source)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    for line in [
        "Aviso: Pasta \"Pedidos\": Scripts não são importados nem executados.",
        "Aviso: Requisição \"Pedidos / Listar\": Exemplos de resposta salvos não são importados: 1.",
        "Aviso: Requisição \"Arquivos / Consulta\": Corpo incompatível (GraphQL)",
    ] {
        assert!(stdout.contains(line), "{stdout}");
    }
    assert!(!stdout.contains("SEGREDO"));
    assert!(!stdout.contains("SCRIPT-"));
    assert!(!stdout.contains("EXEMPLO-"));
}

#[cfg(unix)]
#[test]
fn import_never_overwrites_a_symbolic_link_and_keeps_workspace_private() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("collection.json");
    let destination = directory.path().join("myhttp.json");
    let target = directory.path().join("target.json");
    fs::write(&source, br#"{"item":[]}"#).unwrap();

    let import = |path: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
            .arg("--workspace")
            .arg(path)
            .arg("import-postman")
            .arg(&source)
            .output()
            .unwrap()
    };

    symlink(&target, &destination).unwrap();
    assert!(!import(&destination).status.success());
    assert_eq!(destination.read_link().unwrap(), target);
    assert!(!target.exists());

    assert!(import(&target).status.success());
    let metadata = fs::metadata(&target).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    let before = fs::read(&target).unwrap();
    assert!(!import(&destination).status.success());
    assert_eq!(fs::read(&target).unwrap(), before);
}
