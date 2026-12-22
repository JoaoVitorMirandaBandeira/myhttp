use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use myhttp_core::{AuthType, Workspace};
use serde_json::{Value, json};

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
    // Desativar uma linha não a livra da limpeza.
    let request = &mut workspace.collections[0].requests[0];
    request.headers += "\n# Authorization: Bearer SEGREDO-cabecalho-desativado";
    request.params += "\n# api_key=SEGREDO-consulta-desativada";
    request.headers += "\n# X-Api-Token: SEGREDO-token-desativado";
    // Itens de nome comum saem como foram escritos: aqui eles passam a ter nome sensível.
    request.params = request.params.replace("debug=", "debug_token=");
    let form = workspace.collections[0]
        .requests
        .iter_mut()
        .find(|request| request.name == "Formulário")
        .unwrap();
    form.body = form.body.replace("b=", "senha=");
    form.body += "\ntoken=SEGREDO-campo-ativo";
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
    assert_eq!(stderr.matches("não são limpos").count(), 1, "{stderr}");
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
    let list = collection
        .requests
        .iter()
        .find(|request| request.name == "Listar")
        .unwrap();
    assert_eq!(list.params, "pagina={{pagina}}\n# debug_token=\n# api_key=");
    let form = collection
        .requests
        .iter()
        .find(|request| request.name == "Formulário")
        .unwrap();
    assert_eq!(form.body, "a=1\n# senha=\ntoken=");
    assert_eq!(again.environments.len(), 2);
}

#[test]
fn export_command_preserves_auth_value_made_only_of_variables() {
    let directory = tempfile::tempdir().unwrap();
    let workspace_path = directory.path().join("workspace.json");
    let doc = json!({
        "version": 2,
        "collections": [{
            "id": "c",
            "name": "API",
            "variables": {},
            "auth_type": "Bearer",
            "auth_value": "{{token}}",
            "requests": [
                {
                    "id": "r1", "name": "Herdada", "method": "GET",
                    "url": "https://example.invalid", "headers": "", "params": "",
                    "body_type": "Nenhum", "body": "",
                    "auth_type": "Herdar", "auth_name": "", "auth_value": "", "folder": ""
                },
                {
                    "id": "r2", "name": "Literal", "method": "GET",
                    "url": "https://example.invalid", "headers": "", "params": "",
                    "body_type": "Nenhum", "body": "",
                    "auth_type": "Bearer", "auth_name": "",
                    "auth_value": "SEGREDO-literal", "folder": ""
                }
            ]
        }],
        "environments": [{
            "id": "e",
            "name": "Local",
            "variables": {"token": "SEGREDO-var"}
        }]
    });
    fs::write(&workspace_path, doc.to_string()).unwrap();

    let output = engine(&workspace_path, &["export-insomnia".as_ref()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stdout.contains("SEGREDO"), "{stdout}");
    assert!(!stderr.contains("SEGREDO"), "{stderr}");
    assert!(
        stderr.contains("Perda: valores sensíveis removidos: 2."),
        "{stderr}"
    );
    let exported: Value = serde_json::from_str(&stdout).unwrap();
    let resources = exported["resources"].as_array().unwrap();
    let find = |name: &str| {
        resources
            .iter()
            .find(|resource| resource["name"] == name)
            .unwrap()
    };
    assert_eq!(
        find("Herdada")["authentication"],
        json!({"type": "bearer", "token": "{{ _.token }}"})
    );
    assert_eq!(
        find("Literal")["authentication"],
        json!({"type": "bearer", "token": ""})
    );
}

#[test]
fn single_environment_is_activated_only_with_a_single_collection() {
    let directory = tempfile::tempdir().unwrap();
    let mut resources = vec![
        json!({"_id": "w1", "_type": "workspace", "name": "A"}),
        json!({"_id": "b1", "_type": "environment", "parentId": "w1", "data": {}}),
        json!({"_id": "s1", "_type": "environment", "parentId": "b1", "name": "Dev",
               "data": {"token": "SEGREDO"}}),
    ];
    let load = |name: &str, resources: &[Value]| {
        let source = directory.path().join(format!("{name}.insomnia.json"));
        let destination = directory.path().join(format!("{name}.json"));
        let data = json!({"_type": "export", "__export_format": 4, "resources": resources});
        fs::write(&source, data.to_string()).unwrap();
        assert!(import(&source, &destination).status.success());
        Workspace::load(&destination).unwrap()
    };

    let single = load("uma", &resources);
    assert_eq!(single.active_environment, single.environments[0].id);

    resources.push(json!({"_id": "w2", "_type": "workspace", "name": "B"}));
    let both = load("duas", &resources);
    assert_eq!(both.collections.len(), 2);
    assert_eq!(both.environments.len(), 1);
    assert_eq!(both.active_environment, "");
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
