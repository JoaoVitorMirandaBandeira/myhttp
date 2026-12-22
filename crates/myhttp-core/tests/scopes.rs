use myhttp_core::{AuthType, PrepareError, Scope, Workspace, WorkspaceError};
use serde_json::json;

fn workspace() -> Workspace {
    let doc = json!({
        "version": 2,
        "active_environment": "e",
        "environments": [{"id":"e", "name":"Local", "variables":{"token":"ambiente"}}],
        "collections": [{
            "id":"c", "name":"API", "variables":{"token":"colecao", "base":"https://example.invalid"},
            "auth_type":"Basic", "auth_name":"user", "auth_value":"pass",
            "folders":[
                {"id":"f", "path":"A / B", "variables":{"token":"filha", "alias":"{{token}}"},
                 "auth_type":"Bearer", "auth_value":"{{alias}}"},
                {"id":"f", "path":"A / BC", "variables":{"token":"irma"}, "auth_type":"Nenhuma"},
                {"id":"f", "path":"A", "variables":{"token":"raiz"},
                 "auth_type":"API key no header", "auth_name":"X-Custom", "auth_value":"{{token}}"}
            ],
            "requests":[{
                "id":"r", "name":"Teste", "method":"GET", "folder":"A / B / Implícita",
                "variables":{"token":"sintetico-local", "oculta":"{{ausente}}"},
                "url":"{{base}}", "headers":"", "params":"", "body_type":"Nenhum", "body":"",
                "auth_type":"Herdar", "auth_name":"", "auth_value":"{{ignorada}}"
            }]
        }]
    });
    Workspace::from_json(doc.to_string().as_bytes()).unwrap()
}

#[test]
fn inspection_tracks_transitive_uses_and_overrides_in_precedence_order() {
    let mut ws = workspace();
    let c = &ws.collections[0];
    let inspection = ws.inspect("r").unwrap();
    assert_eq!(inspection.environment, Some(&ws.environments[0]));
    assert_eq!(inspection.auth_type, AuthType::Bearer);
    assert_eq!(inspection.auth_origin, Some(Scope::Folder(&c.folders[0])));
    assert_eq!(inspection.variables.len(), 3);
    assert_eq!(inspection.variables["base"], [Scope::Collection(c)]);
    assert_eq!(
        inspection.variables["alias"],
        [Scope::Folder(&c.folders[0])]
    );
    assert_eq!(
        inspection.variables["token"],
        [
            Scope::Request(&c.requests[0]),
            Scope::Environment(&ws.environments[0]),
            Scope::Folder(&c.folders[0]),
            Scope::Folder(&c.folders[2]),
            Scope::Collection(c)
        ]
    );
    let prepared = ws.prepare("r").unwrap();
    assert_eq!(prepared.headers[0].1, "Bearer sintetico-local");
    assert!(
        !format!("{ws:?}{inspection:?}{prepared:?}{:?}", prepared.headers)
            .contains("sintetico-local")
    );

    ws.collections[0].requests[0].variables.clear();
    assert_eq!(ws.prepare("r").unwrap().headers[0].1, "Bearer ambiente");
    ws.active_environment.clear();
    assert_eq!(ws.prepare("r").unwrap().headers[0].1, "Bearer filha");
    ws.collections[0].folders[0].variables.remove("token");
    assert_eq!(ws.prepare("r").unwrap().headers[0].1, "Bearer raiz");
    ws.collections[0].folders[2].variables.clear();
    assert_eq!(ws.prepare("r").unwrap().headers[0].1, "Bearer colecao");
}

#[test]
fn inherited_auth_stops_at_explicit_none_and_distinguishes_no_rule() {
    let mut ws = workspace();
    ws.collections[0].folders[0].auth_type = AuthType::Inherit;
    ws.collections[0].requests[0].headers = "x-Custom: um\nX-CUSTOM: dois".into();
    let prepared = ws.prepare("r").unwrap();
    assert_eq!(prepared.headers.len(), 1);
    assert_eq!(prepared.headers[0].0, "x-custom");
    assert_eq!(prepared.headers[0].1, "sintetico-local");
    assert!(prepared.headers[0].1.is_sensitive());

    ws.collections[0].requests[0].headers.clear();
    ws.collections[0].folders[2].auth_type = AuthType::None;
    assert!(ws.prepare("r").unwrap().headers.is_empty());
    assert_eq!(
        ws.inspect("r").unwrap().auth_origin,
        Some(Scope::Folder(&ws.collections[0].folders[2]))
    );
    ws.collections[0].folders.clear();
    assert_eq!(ws.prepare("r").unwrap().headers[0].1, "Basic dXNlcjpwYXNz");
    assert_eq!(
        ws.inspect("r").unwrap().auth_origin,
        Some(Scope::Collection(&ws.collections[0]))
    );

    ws.collections[0].requests[0].auth_type = AuthType::None;
    assert!(ws.prepare("r").unwrap().headers.is_empty());
    assert_eq!(
        ws.inspect("r").unwrap().auth_origin,
        Some(Scope::Request(&ws.collections[0].requests[0]))
    );
    ws.collections[0].requests[0].auth_type = AuthType::Inherit;
    ws.collections[0].auth_type = AuthType::None;
    assert_eq!(ws.inspect("r").unwrap().auth_type, AuthType::None);
    assert!(ws.inspect("r").unwrap().auth_origin.is_some());
    ws.collections[0].auth_type = AuthType::Inherit;
    assert_eq!(ws.inspect("r").unwrap().auth_origin, None);
    assert!(ws.prepare("r").unwrap().headers.is_empty());
}

#[test]
fn explicit_query_auth_replaces_all_decoded_matches_without_reencoding_other_pairs() {
    let mut ws = workspace();
    let req = &mut ws.collections[0].requests[0];
    req.auth_type = AuthType::ApiQuery;
    req.auth_name = "{{key}}".into();
    req.variables.insert("key".into(), "api key".into());
    req.auth_value = "{{alias}}".into();
    req.url = "{{base}}?api%20key=um&tag=%2f&api+key&tag=a%20b#local".into();
    req.params = "api key=dois\n{{key}}=tres\nAPI KEY=outra".into();
    let prepared = ws.prepare("r").unwrap();
    assert!(prepared.headers.is_empty());
    assert_eq!(
        prepared.url.query(),
        Some("tag=%2f&tag=a%20b&API+KEY=outra&api+key=sintetico-local")
    );
    assert_eq!(
        ws.inspect("r").unwrap().auth_origin,
        Some(Scope::Request(&ws.collections[0].requests[0]))
    );
}

#[test]
fn missing_and_cyclic_variables_report_the_original_field_and_line_without_values() {
    for (field, text, location) in [
        ("url", "{{ref}}", "URL"),
        ("headers", "\nX: {{ref}}", "cabeçalhos, linha 2"),
        ("params", "a=b\n\n{{ref}}=c", "parâmetros, linha 3"),
        ("body", "{{ref}}", "corpo"),
        ("form", "\na={{ref}}", "corpo do formulário, linha 2"),
        ("auth_value", "{{ref}}", "autenticação"),
    ] {
        let mut ws = workspace();
        let c = &mut ws.collections[0];
        let req = &mut c.requests[0];
        match field {
            "url" => req.url = text.into(),
            "headers" => req.headers = text.into(),
            "params" => req.params = text.into(),
            "auth_value" => c.folders[0].auth_value = text.into(),
            _ => {
                req.body = text.into();
                req.body_type = if field == "form" {
                    myhttp_core::BodyType::Form
                } else {
                    myhttp_core::BodyType::Json
                };
            }
        }
        c.variables
            .insert("ref".into(), "sintetico-privado{{alvo}}".into());
        let err = ws.prepare("r").unwrap_err();
        assert!(
            matches!(&err, PrepareError::Undefined {field, name} if field == location && name == "alvo")
        );
        assert!(!format!("{err}{err:?}").contains("sintetico-privado"));
        ws.collections[0].folders[0]
            .variables
            .insert("alvo".into(), "{{ref}}".into());
        let err = ws.inspect("r").unwrap_err();
        assert!(
            matches!(&err, PrepareError::VariableCycle {field, name} if field == location && name == "ref")
        );
        assert!(!format!("{err}{err:?}").contains("sintetico-privado"));
    }
}

#[test]
fn v2_omits_defaults_round_trips_scopes_and_never_replaces_incompatible_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let ws = workspace();
    ws.save(&path).unwrap();
    assert_eq!(Workspace::load(&path).unwrap(), ws);
    let legacy = Workspace::from_json(include_bytes!("fixtures/workspace-v1.json")).unwrap();
    legacy.save(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut expected: serde_json::Value =
        serde_json::from_slice(include_bytes!("fixtures/workspace-v1.json")).unwrap();
    expected["version"] = json!(2);
    assert_eq!(saved, expected);

    for pointer in [
        "/collections/0/auth_type",
        "/collections/0/folders/0/auth_value",
        "/collections/0/folders/0/variables",
        "/collections/0/requests/0/variables",
    ] {
        let mut doc = serde_json::to_value(&ws).unwrap();
        doc["version"] = json!(2);
        *doc.pointer_mut(pointer).unwrap() = json!(["incompativel"]);
        let bytes = serde_json::to_vec(&doc).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches!(
            Workspace::load(&path),
            Err(WorkspaceError::Invalid)
        ));
        assert!(legacy.save(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn inspection_accepts_a_secret_url_without_opening_the_vault() {
    let mut ws = workspace();
    ws.environments[0]
        .variables
        .insert("auth_url".into(), "myhttp-secret://keyring/url".into());
    ws.collections[0].requests[0].url = "{{auth_url}}/login".into();
    let prepared = ws
        .prepare_with_secrets("r", |raw| {
            Ok((raw == "myhttp-secret://keyring/url").then(|| "https://example.invalid".into()))
        })
        .unwrap();
    assert_eq!(prepared.url.path(), "/login");
    let info = ws.inspect("r").unwrap();
    assert_eq!(info.environment, Some(&ws.environments[0]));
    assert_eq!(
        info.variables["auth_url"],
        [Scope::Environment(&ws.environments[0])]
    );
    assert_eq!(
        info.auth_origin,
        Some(Scope::Folder(&ws.collections[0].folders[0]))
    );
    assert!(info.variables.contains_key("token"));
}

#[test]
fn inspection_accepts_a_header_name_from_a_secret_reference() {
    let mut ws = workspace();
    let req = &mut ws.collections[0].requests[0];
    req.variables
        .insert("header".into(), "myhttp-secret://env/HEADER".into());
    req.headers = "{{header}}: {{token}}".into();
    assert!(matches!(ws.prepare("r"), Err(PrepareError::Header)));
    assert!(ws.inspect("r").unwrap().variables.contains_key("header"));
}

#[test]
fn inspection_collects_body_variables_even_when_http_validation_would_fail() {
    let mut ws = workspace();
    let req = &mut ws.collections[0].requests[0];
    req.method = "HEAD".into();
    req.body_type = myhttp_core::BodyType::Form;
    req.body = "item={{base}}".into();
    req.url = "https://example.invalid".into();
    assert!(matches!(ws.prepare("r"), Err(PrepareError::HeadBody)));
    assert!(ws.inspect("r").unwrap().variables.contains_key("base"));

    ws.collections[0].requests[0].method = "inválido".into();
    assert!(matches!(ws.prepare("r"), Err(PrepareError::Method)));
    assert!(ws.inspect("r").unwrap().variables.contains_key("base"));
}

#[test]
fn inspection_reports_variable_errors_even_in_unfinished_headers() {
    let mut ws = workspace();
    let req = &mut ws.collections[0].requests[0];
    req.url = "incompleta".into();
    req.headers = "sem separador\n{{ausente}}".into();
    assert!(
        matches!(ws.inspect("r"), Err(PrepareError::Undefined { field, name })
        if field == "cabeçalhos, linha 2" && name == "ausente")
    );
}

#[test]
fn preparation_skips_headers_replaced_by_authentication() {
    let mut ws = workspace();
    let secret = |raw: &str| {
        assert!(!raw.contains("antigo"), "cabeçalho substituído resolvido");
        Ok(None)
    };
    ws.collections[0].requests[0].headers =
        "authorization: myhttp-secret://env/antigo\nAuthorization: {{ausente}}".into();
    let prepared = ws.prepare_with_secrets("r", secret).unwrap();
    assert_eq!(prepared.headers.len(), 1);
    assert_eq!(prepared.headers[0].1, "Bearer sintetico-local");
    assert!(ws.inspect("r").is_ok());

    let req = &mut ws.collections[0].requests[0];
    req.auth_type = AuthType::Basic;
    req.auth_name = "usuario".into();
    req.auth_value = "nova".into();
    assert_eq!(
        ws.prepare_with_secrets("r", secret).unwrap().headers.len(),
        1
    );

    // O nome da API key pode vir de uma variável.
    let req = &mut ws.collections[0].requests[0];
    req.variables.insert("chave".into(), "X-Chave".into());
    req.auth_type = AuthType::ApiHeader;
    req.auth_name = "{{chave}}".into();
    req.headers = "x-chave: {{ausente}}\n{{chave}}: myhttp-secret://env/antigo".into();
    let prepared = ws.prepare_with_secrets("r", secret).unwrap();
    assert_eq!(prepared.headers.len(), 1);
    assert_eq!(prepared.headers[0].1, "nova");

    // Sem substituição, o cabeçalho continua sendo resolvido.
    let req = &mut ws.collections[0].requests[0];
    req.auth_type = AuthType::None;
    req.headers = "Authorization: {{ausente}}".into();
    assert!(matches!(
        ws.prepare("r"),
        Err(PrepareError::Undefined { .. })
    ));
}

#[test]
fn preparation_rejects_invalid_targets_before_resolving_auth() {
    let mut ws = workspace();
    ws.collections[0].folders[0].auth_value = "myhttp-secret://keyring/credencial".into();
    let secret = |raw: &str| {
        assert!(!raw.starts_with("myhttp-secret://"));
        Ok(None)
    };
    ws.collections[0].requests[0].url = "incompleta".into();
    assert!(matches!(
        ws.prepare_with_secrets("r", secret),
        Err(PrepareError::Url)
    ));
    ws.collections[0].requests[0].method = "inválido".into();
    assert!(matches!(
        ws.prepare_with_secrets("r", secret),
        Err(PrepareError::Method)
    ));
}
