use myhttp_core::{ExportLoss, HeaderState, PrepareError, Workspace, export_insomnia};
use serde_json::{Value, json};
use tempfile::tempdir;

/// Requisição `r` na pasta `A / B`, com os cabeçalhos e a lista de herdados desativados dados.
fn request(headers: &str, disabled: &[&str]) -> Value {
    json!({
        "id": "r", "name": "Teste", "method": "GET", "url": "https://example.invalid/",
        "headers": headers, "params": "", "body_type": "Nenhum", "body": "",
        "auth_type": "Nenhuma", "auth_name": "", "auth_value": "", "folder": "A / B",
        "disabled_inherited_headers": disabled
    })
}

/// Coleção com cabeçalhos em três níveis: coleção, pasta `A` e pasta `A / B`.
fn workspace(request: Value) -> Workspace {
    let doc = json!({
        "version": 2,
        "environments": [],
        "collections": [{
            "id": "c", "name": "API", "variables": {},
            "headers": "X-Trace: c1\nX-Keep: ck\nX-Repeat: r1\nX-Repeat: r2",
            "folders": [
                {"id": "a", "path": "A", "variables": {}, "headers": "x-trace: a1"},
                {"id": "ab", "path": "A / B", "variables": {},
                 "headers": "X-Multi: 1\nX-Multi: 2\nX-Repeat: deep"}
            ],
            "requests": [request]
        }]
    });
    Workspace::from_json(doc.to_string().as_bytes()).unwrap()
}

/// Nomes e valores enviados, com os nomes em minúsculas, como o transporte os entrega.
fn sent(ws: &Workspace) -> Vec<(String, String)> {
    ws.prepare("r")
        .unwrap()
        .headers
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.to_str().unwrap().to_owned()))
        .collect()
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn nearest_level_wins_without_case_and_repeats_stay_in_their_level() {
    let ws = workspace(request("X-Keep: rk", &[]));
    assert_eq!(
        sent(&ws),
        pairs(&[
            ("x-trace", "a1"),
            ("x-multi", "1"),
            ("x-multi", "2"),
            ("x-repeat", "deep"),
            ("x-keep", "rk"),
        ])
    );
}

#[test]
fn a_disabled_line_in_the_request_does_not_disable_an_inherited_header() {
    let ws = workspace(request("# X-Keep: nao", &[]));
    // Coleção primeiro, depois as pastas da externa para a interna.
    assert_eq!(
        sent(&ws),
        pairs(&[
            ("x-keep", "ck"),
            ("x-trace", "a1"),
            ("x-multi", "1"),
            ("x-multi", "2"),
            ("x-repeat", "deep"),
        ])
    );
}

#[test]
fn disabled_inherited_names_are_skipped_at_every_level_without_case() {
    let ws = workspace(request("", &["X-TRACE", "x-multi"]));
    assert_eq!(sent(&ws), pairs(&[("x-keep", "ck"), ("x-repeat", "deep")]));
}

#[test]
fn inspection_lists_inherited_headers_with_their_state() {
    let ws = workspace(request("X-Keep: rk", &["x-multi"]));
    let states: Vec<(&str, HeaderState)> = ws
        .inherited_headers("r")
        .unwrap()
        .iter()
        .map(|header| (header.name, header.state))
        .collect();
    assert_eq!(
        states,
        vec![
            ("X-Trace", HeaderState::Replaced),
            ("X-Keep", HeaderState::Replaced),
            ("X-Repeat", HeaderState::Replaced),
            ("X-Repeat", HeaderState::Replaced),
            ("x-trace", HeaderState::Active),
            ("X-Multi", HeaderState::Disabled),
            ("X-Multi", HeaderState::Disabled),
            ("X-Repeat", HeaderState::Active),
        ]
    );
    let inspection = ws.inspect("r").unwrap();
    assert_eq!(inspection.headers.len(), 8);
}

#[test]
fn undefined_variable_in_a_replaced_line_does_not_block_sending() {
    let doc = json!({
        "version": 2,
        "environments": [],
        "collections": [{
            "id": "c", "name": "API", "variables": {},
            "headers": "X-Late: {{ausente}}",
            "requests": [request("x-late: ok", &[])]
        }]
    });
    let ws = Workspace::from_json(doc.to_string().as_bytes()).unwrap();
    assert_eq!(sent(&ws), pairs(&[("x-late", "ok")]));
    assert!(ws.inspect("r").unwrap().variables.is_empty());
}

#[test]
fn undefined_variable_in_an_active_inherited_line_names_its_origin() {
    let doc = json!({
        "version": 2,
        "environments": [],
        "collections": [{
            "id": "c", "name": "API", "variables": {},
            "headers": "X-Late: {{ausente}}",
            "requests": [request("", &[])]
        }]
    });
    let ws = Workspace::from_json(doc.to_string().as_bytes()).unwrap();
    // A lista da aba não resolve valores, então funciona mesmo com a variável faltando.
    assert_eq!(
        ws.inherited_headers("r").unwrap()[0].state,
        HeaderState::Active
    );
    match ws.prepare("r") {
        Err(PrepareError::Undefined { field, name }) => {
            assert_eq!(field, "cabeçalhos da coleção, linha 1");
            assert_eq!(name, "ausente");
        }
        other => panic!("esperado erro de variável indefinida, veio {other:?}"),
    }
}

#[test]
fn authentication_wins_over_an_inherited_header_and_skips_its_value() {
    let doc = json!({
        "version": 2,
        "environments": [],
        "collections": [{
            "id": "c", "name": "API", "variables": {},
            "headers": "Authorization: {{ausente}}",
            "requests": [{
                "id": "r", "name": "Teste", "method": "GET", "url": "https://example.invalid/",
                "headers": "", "params": "", "body_type": "Nenhum", "body": "",
                "auth_type": "Bearer", "auth_name": "", "auth_value": "t", "folder": "",
                "disabled_inherited_headers": []
            }]
        }]
    });
    let ws = Workspace::from_json(doc.to_string().as_bytes()).unwrap();
    assert_eq!(sent(&ws), pairs(&[("authorization", "Bearer t")]));
}

#[test]
fn workspace_without_the_new_fields_serializes_without_them() {
    let doc = json!({
        "version": 2,
        "environments": [],
        "collections": [{
            "id": "c", "name": "API", "variables": {},
            "requests": [{
                "id": "r", "name": "Teste", "method": "GET", "url": "https://example.invalid/",
                "headers": "", "params": "", "body_type": "Nenhum", "body": "",
                "auth_type": "Nenhuma", "auth_name": "", "auth_value": "", "folder": ""
            }]
        }]
    });
    let ws = Workspace::from_json(doc.to_string().as_bytes()).unwrap();
    let collection = serde_json::to_value(&ws.collections[0]).unwrap();
    assert!(collection.get("headers").is_none());
    let request = serde_json::to_value(&ws.collections[0].requests[0]).unwrap();
    assert!(request.get("disabled_inherited_headers").is_none());
}

#[test]
fn inherited_headers_survive_the_file_tree_round_trip() {
    let ws = workspace(request("", &["x-multi"]));
    let directory = tempdir().unwrap();
    let export = directory.path().join("export");
    ws.export_files(&export).unwrap();
    let imported = Workspace::import_files(&export).unwrap();
    assert_eq!(imported.collections[0].headers, ws.collections[0].headers);
    assert_eq!(
        imported.collections[0].folders[1].headers,
        ws.collections[0].folders[1].headers
    );
    assert_eq!(
        imported.collections[0].requests[0].disabled_inherited_headers,
        ["x-multi"]
    );
}

#[test]
fn insomnia_export_reports_inherited_headers_as_lost() {
    let ws = workspace(request("", &[]));
    assert!(
        export_insomnia(&ws)
            .losses
            .contains(&ExportLoss::InheritedHeaders)
    );
}
