use std::fs;

use myhttp_core::{ExportLoss, PrepareError, Workspace, export_insomnia};
use serde_json::{Value, json};
use tempfile::tempdir;

const V1: &[u8] = include_bytes!("fixtures/workspace-v1.json");

/// Requisição de teste com o campo `graphql` dado e os demais campos vazios.
fn request(method: &str, graphql: Value) -> Value {
    json!({
        "id": "r",
        "name": "Consulta",
        "method": method,
        "url": "https://example.invalid/graphql",
        "headers": "",
        "params": "",
        "body_type": "Nenhum",
        "body": "",
        "auth_type": "Nenhuma",
        "auth_name": "",
        "auth_value": "",
        "folder": "",
        "variables": {},
        "graphql": graphql
    })
}

fn workspace_with(request: Value) -> Workspace {
    let document = json!({
        "version": 2,
        "collections": [{
            "id": "c",
            "name": "API",
            "variables": {},
            "requests": [request]
        }],
        "environments": []
    });
    Workspace::from_json(document.to_string().as_bytes()).unwrap()
}

fn sent_body(workspace: &Workspace) -> Value {
    let prepared = workspace.prepare("r").unwrap();
    serde_json::from_slice(&prepared.body.unwrap()).unwrap()
}

#[test]
fn sends_query_and_variables_as_post_json() {
    let document = request(
        "POST",
        json!({"query": "{ viewer { id } }", "variables": "{\"id\": 7, \"nota\": 1.50}"}),
    );
    let workspace = workspace_with(document);
    let prepared = workspace.prepare("r").unwrap();
    assert_eq!(prepared.method, "POST");
    let content_type = prepared
        .headers
        .iter()
        .find(|(name, _)| name == "content-type")
        .map(|(_, value)| value.to_str().unwrap());
    assert_eq!(content_type, Some("application/json"));
    // As variáveis seguem como foram escritas: o número 1.50 não vira 1.5.
    let raw = String::from_utf8(prepared.body.unwrap()).unwrap();
    assert!(raw.contains("1.50"), "{raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        body,
        json!({"query": "{ viewer { id } }", "variables": {"id": 7, "nota": 1.5}})
    );
}

#[test]
fn query_keeps_quotes_and_newlines_from_variables() {
    let mut document = request(
        "POST",
        json!({"query": "{ busca(texto: \"{{texto}}\") { id } }", "variables": ""}),
    );
    document["variables"] = json!({"texto": "a\"b\nc"});
    let workspace = workspace_with(document);
    let body = sent_body(&workspace);
    assert_eq!(body["query"], "{ busca(texto: \"a\"b\nc\") { id } }");
    assert_eq!(body["variables"], json!({}));
}

#[test]
fn variables_resolve_inside_and_outside_quotes() {
    let mut document = request(
        "POST",
        json!({
            "query": "query($n: Int) { x(n: $n) }",
            "variables": "{\"nome\": \"{{nome}}\", \"n\": {{n}}}"
        }),
    );
    document["variables"] = json!({"nome": "Ana", "n": "3"});
    let body = sent_body(&workspace_with(document));
    assert_eq!(body["variables"], json!({"nome": "Ana", "n": 3}));
}

#[test]
fn empty_variables_send_an_empty_object() {
    for variables in ["", "   \n"] {
        let body = sent_body(&workspace_with(request(
            "POST",
            json!({"query": "{ a }", "variables": variables}),
        )));
        assert_eq!(body, json!({"query": "{ a }", "variables": {}}));
    }
}

#[test]
fn invalid_variables_are_refused_without_echoing_them() {
    for variables in ["{\"segredo\": ", "[1, 2]", "\"texto\""] {
        let workspace = workspace_with(request(
            "POST",
            json!({"query": "{ a }", "variables": variables}),
        ));
        let error = workspace.prepare("r").unwrap_err();
        assert!(
            matches!(error, PrepareError::GraphQlVariables),
            "{variables}: {error:?}"
        );
        assert!(!error.to_string().contains("segredo"), "{error}");
    }
}

#[test]
fn get_and_head_are_refused_for_graphql() {
    for method in ["GET", "HEAD"] {
        let workspace = workspace_with(request(method, json!({"query": "{ a }", "variables": ""})));
        assert!(
            matches!(workspace.prepare("r"), Err(PrepareError::GraphQlMethod)),
            "{method}"
        );
    }
}

#[test]
fn graphql_cannot_combine_with_a_body_or_upload() {
    let mut with_body = request("POST", json!({"query": "{ a }", "variables": ""}));
    with_body["body_type"] = json!("JSON");
    with_body["body"] = json!("{}");
    assert!(matches!(
        workspace_with(with_body).prepare("r"),
        Err(PrepareError::GraphQlWithBody)
    ));

    let mut with_upload = request("POST", json!({"query": "{ a }", "variables": ""}));
    with_upload["upload"] = json!({"type": "file", "path": "/tmp/a.bin"});
    assert!(matches!(
        workspace_with(with_upload).prepare("r"),
        Err(PrepareError::GraphQlWithBody)
    ));
}

#[test]
fn own_content_type_is_kept() {
    let mut document = request("POST", json!({"query": "{ a }", "variables": ""}));
    document["headers"] = json!("Content-Type: application/graphql+json");
    let prepared = workspace_with(document).prepare("r").unwrap();
    let types: Vec<&str> = prepared
        .headers
        .iter()
        .filter(|(name, _)| name == "content-type")
        .map(|(_, value)| value.to_str().unwrap())
        .collect();
    assert_eq!(types, ["application/graphql+json"]);
}

#[test]
fn variables_are_inspected_like_the_body() {
    let mut document = request(
        "POST",
        json!({"query": "{ a(t: \"{{token}}\") }", "variables": "{\"id\": {{id}}}"}),
    );
    document["variables"] = json!({"id": "1", "token": "t"});
    let workspace = workspace_with(document);
    let inspection = workspace.inspect("r").unwrap();
    let names: Vec<&str> = inspection.variables.keys().copied().collect();
    assert_eq!(names, ["id", "token"]);
}

#[test]
fn saved_workspace_keeps_graphql_and_legacy_files_stay_without_it() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");

    let legacy = Workspace::from_json(V1).unwrap();
    legacy.save(&path).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("\"graphql\""), "{saved}");
    assert_eq!(Workspace::load(&path).unwrap(), legacy);

    let workspace = workspace_with(request(
        "POST",
        json!({"query": "{ a }", "variables": "{\"x\": 1}"}),
    ));
    workspace.save(&path).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("\"graphql\""), "{saved}");
    assert_eq!(Workspace::load(&path).unwrap(), workspace);
}

#[test]
fn export_files_keep_graphql_fields() {
    let directory = tempdir().unwrap();
    let target = directory.path().join("exportado");
    let workspace = workspace_with(request(
        "POST",
        json!({"query": "{ a }", "variables": "{\"x\": 1}"}),
    ));
    workspace.export_files(&target).unwrap();
    let imported = Workspace::import_files(&target).unwrap();
    assert_eq!(imported, workspace);
}

#[test]
fn insomnia_export_reports_the_graphql_body_as_lost() {
    let workspace = workspace_with(request("POST", json!({"query": "{ a }", "variables": ""})));
    let export = export_insomnia(&workspace);
    assert!(export.losses.contains(&ExportLoss::GraphQl));
}
