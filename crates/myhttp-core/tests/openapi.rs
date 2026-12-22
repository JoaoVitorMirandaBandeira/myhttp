use myhttp_core::{
    AuthType, BodyType, Collection, MAX_OPENAPI_BYTES, OpenApiError, OpenApiImport,
    OperationStatus, Request, Workspace, import_openapi,
};
use serde_json::{Value, json};
use tempfile::tempdir;

const YAML_30: &[u8] = include_bytes!("fixtures/openapi-3.0.yaml");
const JSON_31: &[u8] = include_bytes!("fixtures/openapi-3.1.json");

fn import(document: &Value) -> OpenApiImport {
    import_openapi(&serde_json::to_vec(document).unwrap()).unwrap()
}

fn document(paths: Value) -> Value {
    json!({
        "openapi": "3.0.3",
        "info": {"title": "API", "version": "1"},
        "servers": [{"url": "https://api.test"}],
        "paths": paths
    })
}

fn request<'a>(collection: &'a Collection, method: &str, url_end: &str) -> &'a Request {
    collection
        .requests
        .iter()
        .find(|request| request.method == method && request.url.ends_with(url_end))
        .unwrap_or_else(|| panic!("requisição {method} {url_end} não encontrada"))
}

fn status<'a>(import: &'a OpenApiImport, method: &str, path: &str) -> &'a OperationStatus {
    &import
        .report
        .iter()
        .find(|entry| entry.method.as_deref() == Some(method) && entry.path == path)
        .unwrap_or_else(|| panic!("relatório sem {method} {path}"))
        .status
}

fn reasons(import: &OpenApiImport, method: &str, path: &str) -> String {
    match status(import, method, path) {
        OperationStatus::Incomplete(reasons) => reasons.join(" | "),
        other => panic!("{method} {path} deveria estar incompleta: {other:?}"),
    }
}

/// Preenche as variáveis de autenticação e prepara cada requisição pelo núcleo.
fn workspace(mut collection: Collection, values: &[(&str, &str)]) -> Workspace {
    for (name, value) in values {
        collection
            .variables
            .insert((*name).to_owned(), (*value).to_owned());
    }
    Workspace {
        collections: vec![collection],
        ..Workspace::default()
    }
}

#[test]
fn yaml_30_preserves_method_path_parameters_examples_and_servers() {
    let imported = import_openapi(YAML_30).unwrap();
    let collection = &imported.collection;
    assert_eq!(collection.name, "Loja sintética");
    assert_eq!(collection.requests.len(), 6);
    assert_eq!(
        collection.variables["baseUrl"],
        "https://api.loja.test:8443/v1"
    );
    assert_eq!(collection.variables["pedidoId"], "a%20b%2Fc");
    assert_eq!(collection.auth_type, AuthType::Bearer);
    assert_eq!(collection.auth_value, "{{bearerAuth}}");
    assert_eq!(collection.variables["bearerAuth"], "");

    let folders: Vec<_> = collection.folders.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(folders, ["Pedidos-Vendas"]);

    let list = request(collection, "GET", "/pedidos");
    assert_eq!(list.name, "Listar pedidos");
    assert_eq!(list.folder, "Pedidos-Vendas");
    assert_eq!(list.url, "{{baseUrl}}/pedidos");
    assert_eq!(list.params, "limite=10\nstatus=novo\nstatus=pago");
    assert_eq!(list.headers, "X-Cliente: myhttp");
    assert_eq!(list.auth_type, AuthType::Inherit);

    let create = request(collection, "POST", "/pedidos");
    assert_eq!(create.name, "criarPedido");
    assert_eq!(create.body_type, BodyType::Json);
    assert_eq!(
        serde_json::from_str::<Value>(&create.body).unwrap(),
        json!({"item": "café", "quantidade": 2})
    );

    let read = request(collection, "GET", "/{{pedidoId}}");
    assert_eq!(read.name, "GET /pedidos/{pedidoId}");

    let delete = request(collection, "DELETE", "/{{pedidoId}}");
    assert_eq!(delete.auth_type, AuthType::None);
    assert_eq!(delete.url, "https://admin.loja.test/pedidos/{{pedidoId}}");

    let login = request(collection, "POST", "/login");
    assert_eq!(login.auth_type, AuthType::Basic);
    assert_eq!(login.auth_name, "{{basicAuthUsuario}}");
    assert_eq!(login.auth_value, "{{basicAuthSenha}}");
    assert_eq!(login.body_type, BodyType::Form);
    let mut lines: Vec<_> = login.body.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines, ["lembrar=true", "usuario=maria"]);
}

#[test]
fn inherited_parameters_are_overridden_by_the_operation() {
    let imported = import_openapi(YAML_30).unwrap();
    let read = request(&imported.collection, "GET", "/{{pedidoId}}");
    assert_eq!(read.params, "detalhe=completo");
    assert_eq!(read.headers, "X-Trace: da-operacao");

    let delete = request(&imported.collection, "DELETE", "/{{pedidoId}}");
    assert_eq!(delete.params, "detalhe=curto");
    assert_eq!(delete.headers, "x-trace: do-caminho");
}

#[test]
fn report_distinguishes_imported_incomplete_and_ignored() {
    let imported = import_openapi(YAML_30).unwrap();
    assert_eq!(imported.report.len(), 7);
    assert_eq!(
        status(&imported, "POST", "/pedidos"),
        &OperationStatus::Imported
    );
    assert_eq!(
        status(&imported, "DELETE", "/pedidos/{pedidoId}"),
        &OperationStatus::Imported
    );
    assert!(reasons(&imported, "GET", "/pedidos").contains("cookie"));
    let reports = reasons(&imported, "POST", "/relatorios");
    assert!(reports.contains("OAuth2"));
    assert!(reports.contains("Tipo de corpo sem suporte"));

    let external = imported
        .report
        .iter()
        .find(|entry| entry.path == "/externo")
        .unwrap();
    assert_eq!(external.method, None);
    let OperationStatus::Ignored(reason) = &external.status else {
        panic!("item remoto deveria ser ignorado");
    };
    assert!(reason.contains("remota"));
    assert!(!reason.contains("exemplo.invalid"));
}

#[test]
fn yaml_30_requests_are_prepared_and_survive_a_round_trip() {
    let collection = import_openapi(YAML_30).unwrap().collection;
    let list = request(&collection, "GET", "/pedidos").id.clone();
    let delete = request(&collection, "DELETE", "/{{pedidoId}}").id.clone();
    let login = request(&collection, "POST", "/login").id.clone();
    let workspace = workspace(
        collection,
        &[
            ("bearerAuth", "teste"),
            ("basicAuthUsuario", "u"),
            ("basicAuthSenha", "s"),
        ],
    );

    let directory = tempdir().unwrap();
    let path = directory.path().join("myhttp.json");
    workspace.save(&path).unwrap();
    let reloaded = Workspace::load(&path).unwrap();
    assert_eq!(reloaded, workspace);

    let prepared = reloaded.prepare(&list).unwrap();
    assert_eq!(
        prepared.url.as_str(),
        "https://api.loja.test:8443/v1/pedidos?limite=10&status=novo&status=pago"
    );
    assert!(
        prepared
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value == "Bearer teste")
    );

    let prepared = reloaded.prepare(&delete).unwrap();
    assert_eq!(
        prepared.url.as_str(),
        "https://admin.loja.test/pedidos/a%20b%2Fc?detalhe=curto"
    );
    assert!(
        !prepared
            .headers
            .iter()
            .any(|(name, _)| name == "authorization")
    );

    let prepared = reloaded.prepare(&login).unwrap();
    let body = String::from_utf8(prepared.body.unwrap()).unwrap();
    assert!(body.contains("usuario=maria"));
    assert!(prepared.headers.iter().any(
        |(name, value)| name == "content-type" && value == "application/x-www-form-urlencoded"
    ));
}

#[test]
fn json_31_handles_server_precedence_security_and_escaped_refs() {
    let imported = import_openapi(JSON_31).unwrap();
    let collection = &imported.collection;
    assert_eq!(collection.variables["baseUrl"], "https://api.catalogo.test");
    assert_eq!(collection.auth_type, AuthType::ApiQuery);
    assert_eq!(collection.auth_name, "api_key");
    assert_eq!(collection.auth_value, "{{chave}}");
    assert_eq!(collection.variables["id"], "7");

    // Operação vence caminho; caminho vence raiz.
    let update = request(collection, "PUT", "/{{id}}");
    assert_eq!(update.url, "https://escrita.catalogo.test/itens/{{id}}");
    let read = request(collection, "GET", "/{{id}}");
    assert_eq!(read.url, "https://leitura.catalogo.test/base/itens/{{id}}");
    let note = request(collection, "POST", "/notas");
    assert_eq!(note.url, "{{baseUrl}}/notas");

    // A API key ativa não vira parâmetro nem copia o exemplo.
    assert_eq!(update.params, "");
    assert!(!format!("{:?}", collection.variables).contains("sintetico-nao-copiar"));
    assert!(
        !serde_json::to_string(collection)
            .unwrap()
            .contains("sintetico-nao-copiar")
    );

    assert_eq!(update.body_type, BodyType::Json);
    assert_eq!(update.headers, "Content-Type: application/merge-patch+json");
    assert!(update.body.contains("irmão do ref"));
    assert_eq!(read.auth_type, AuthType::ApiHeader);
    assert_eq!(read.auth_name, "X-API-Key");
    assert_eq!(read.auth_value, "{{chaveCabecalho}}");

    // Referência com `~1`, `~0` e `%20`.
    let patch = request(collection, "PATCH", "/notas");
    assert_eq!(
        serde_json::from_str::<Value>(&patch.body).unwrap(),
        json!({"nome": "exemplo"})
    );

    assert_eq!(note.body_type, BodyType::Text);
    assert_eq!(note.body, "");
    assert_eq!(note.auth_type, AuthType::None);
    let note_reasons = reasons(&imported, "POST", "/notas");
    assert!(note_reasons.contains("Corpo obrigatório sem exemplo"));
    assert!(note_reasons.contains("Combinação"));
    assert!(matches!(
        status(&imported, "POST", "webhook itemCriado"),
        OperationStatus::Ignored(_)
    ));

    let id = update.id.clone();
    let prepared = workspace(collection.clone(), &[("chave", "k")])
        .prepare(&id)
        .unwrap();
    assert_eq!(
        prepared.url.as_str(),
        "https://escrita.catalogo.test/itens/7?api_key=k"
    );
    assert!(
        prepared
            .headers
            .iter()
            .any(|(name, value)| name == "content-type" && value == "application/merge-patch+json")
    );
}

#[test]
fn bodies_without_example_stay_empty_and_text_examples_are_valid_json() {
    let imported = import(&document(json!({
        "/opcional": {"post": {"requestBody": {"content": {
            "application/json": {"schema": {"type": "object", "properties": {}}}
        }}}},
        "/obrigatorio": {"post": {"requestBody": {"required": true, "content": {
            "application/json": {"schema": {"type": "object"}}
        }}}},
        "/texto": {"post": {"requestBody": {"content": {
            "application/json": {"example": "texto"}
        }}}},
        "/cabeca": {"head": {"requestBody": {"content": {
            "application/json": {"example": {}}
        }}}}
    })));
    let collection = &imported.collection;
    let optional = request(collection, "POST", "/opcional");
    assert_eq!(optional.body_type, BodyType::None);
    assert_eq!(
        status(&imported, "POST", "/opcional"),
        &OperationStatus::Imported
    );
    let required = request(collection, "POST", "/obrigatorio");
    assert_eq!(required.body_type, BodyType::Json);
    assert_eq!(required.body, "");
    assert!(reasons(&imported, "POST", "/obrigatorio").contains("obrigatório"));
    assert_eq!(request(collection, "POST", "/texto").body, "\"texto\"");
    assert_eq!(
        request(collection, "HEAD", "/cabeca").body_type,
        BodyType::None
    );
    assert!(reasons(&imported, "HEAD", "/cabeca").contains("HEAD"));
}

#[test]
fn reference_cycles_and_missing_targets_are_reported() {
    let mut data = document(json!({
        "/a": {"get": {"parameters": [{"$ref": "#/components/parameters/A"}]}},
        "/b": {"$ref": "#/paths/~1b"},
        "/c": {"post": {"requestBody": {"$ref": "#/components/requestBodies/nada"}}},
        "/d": {"get": {"parameters": [
            {"name": "q", "in": "query", "schema": {"$ref": "#/components/schemas/S"}}
        ]}}
    }));
    data["components"] = json!({
        "parameters": {
            "A": {"$ref": "#/components/parameters/B"},
            "B": {"$ref": "#/components/parameters/A"}
        },
        "schemas": {"S": {"$ref": "#/components/schemas/S"}}
    });
    let imported = import(&data);
    assert!(reasons(&imported, "GET", "/a").contains("circular"));
    assert!(reasons(&imported, "POST", "/c").contains("sem destino"));
    assert!(reasons(&imported, "GET", "/d").contains("circular"));
    assert!(imported.report.iter().any(|entry| entry.path == "/b"
        && matches!(&entry.status, OperationStatus::Ignored(reason) if reason.contains("circular"))));
}

#[test]
fn deep_reference_chains_stop_at_the_limit() {
    let mut schemas = serde_json::Map::new();
    for index in 0..100 {
        schemas.insert(
            format!("S{index}"),
            json!({"$ref": format!("#/components/schemas/S{}", index + 1)}),
        );
    }
    schemas.insert("S100".into(), json!({"example": "fim"}));
    let mut data = document(json!({"/a": {"get": {"parameters": [
        {"name": "q", "in": "query", "schema": {"$ref": "#/components/schemas/S0"}}
    ]}}}));
    data["components"] = json!({ "schemas": schemas });
    let imported = import(&data);
    let text = reasons(&imported, "GET", "/a");
    assert!(text.contains("profunda demais"));
    assert!(text.contains("Parâmetro sem exemplo: q."));
    assert_eq!(imported.collection.requests[0].params, "");
}

#[test]
fn remote_and_file_references_are_reported_without_access() {
    let directory = tempdir().unwrap();
    let secret = directory.path().join("segredo.json");
    std::fs::write(&secret, br#"{"example": "conteudo-do-disco"}"#).unwrap();
    let file = format!("file://{}", secret.display());

    let imported = import(&document(json!({"/a": {"get": {"parameters": [
        {"$ref": "http://127.0.0.1:9/p.json#/P"},
        {"name": "f", "in": "query", "schema": {"$ref": file}},
        {"name": "r", "in": "query", "schema": {"$ref": "outro.yaml#/S"}},
        {"name": "e", "in": "query", "examples": {"x": {"externalValue": "http://127.0.0.1:9/e"}}}
    ]}}})));
    let text = reasons(&imported, "GET", "/a");
    assert!(text.contains("remota"));
    assert!(text.contains("externalValue"));
    assert!(!text.contains("127.0.0.1"));
    for name in ["f", "r", "e"] {
        assert!(text.contains(&format!("Parâmetro sem exemplo: {name}.")));
    }
    assert_eq!(imported.collection.requests[0].params, "");
}

#[test]
fn servers_without_a_usable_address_leave_the_operation_incomplete() {
    let imported = import(&json!({
        "openapi": "3.0.0",
        "paths": {
            "/ausente": {"get": {}},
            "/relativo": {"get": {"servers": [{"url": "/api/v2"}]}},
            "/sem-default": {"get": {"servers": [{"url": "https://{host}"}]}},
            "/ftp": {"get": {"servers": [{"url": "ftp://api.test"}]}},
            "/senha": {"get": {"servers": [{"url": "https://ana:sintetico@api.test/x"}]}}
        }
    }));
    assert!(reasons(&imported, "GET", "/ausente").contains("Servidor ausente"));
    assert!(reasons(&imported, "GET", "/relativo").contains("Servidor relativo"));
    assert!(reasons(&imported, "GET", "/sem-default").contains("sem default"));
    assert!(reasons(&imported, "GET", "/ftp").contains("não é HTTP"));
    assert!(reasons(&imported, "GET", "/senha").contains("não foram copiados"));

    let collection = &imported.collection;
    assert!(!collection.variables.contains_key("baseUrl"));
    assert_eq!(
        request(collection, "GET", "/relativo").url,
        "{{baseUrl}}/api/v2/relativo"
    );
    assert_eq!(
        request(collection, "GET", "/senha").url,
        "https://api.test/x/senha"
    );
    assert!(
        !serde_json::to_string(collection)
            .unwrap()
            .contains("sintetico")
    );
    let id = request(collection, "GET", "/ausente").id.clone();
    assert!(workspace(collection.clone(), &[]).prepare(&id).is_err());
}

#[test]
fn a_broken_operation_server_does_not_fall_back_to_the_root() {
    let imported = import(&document(json!({
        "/a": {"get": {"servers": [{"url": "/interno"}]}}
    })));
    let url = &imported.collection.requests[0].url;
    assert_eq!(url, "{{baseUrlOperacao}}/interno/a");
}

#[test]
fn path_examples_never_leak_between_operations() {
    let parameter = |example: Value| {
        let mut parameter = json!({"name": "id", "in": "path", "required": true});
        if !example.is_null() {
            parameter["example"] = example;
        }
        json!([parameter])
    };
    let imported = import(&document(json!({
        "/a/{id}": {"delete": {"parameters": parameter(Value::Null)}},
        "/b/{id}": {"get": {"parameters": parameter(json!(1))}},
        "/c/{id}": {"get": {"parameters": parameter(json!(2))}},
        "/d/{id}": {"get": {"parameters": parameter(json!(".."))}}
    })));
    let collection = imported.collection.clone();
    assert_eq!(collection.variables["id"], "1");
    let second = request(&collection, "GET", "/c/{{id}}");
    assert_eq!(second.variables["id"], "2");
    assert!(reasons(&imported, "GET", "/d/{id}").contains("inválido"));

    for (method, end) in [
        ("DELETE", "/a/{{id_semExemplo}}"),
        ("GET", "/d/{{id_semExemplo}}"),
    ] {
        let id = request(&collection, method, end).id.clone();
        assert!(workspace(collection.clone(), &[]).prepare(&id).is_err());
    }
}

#[test]
fn unsupported_serialization_styles_are_reported() {
    let imported = import(&document(json!({"/a/{m}": {"get": {"parameters": [
        {"name": "m", "in": "path", "style": "matrix", "example": "x"},
        {"name": "f", "in": "query", "style": "deepObject", "example": {"a": 1}},
        {"name": "o", "in": "query", "example": {"a": 1}},
        {"name": "c", "in": "query", "content": {"application/json": {}}},
        {"name": "v", "in": "query", "explode": false, "example": [1, 2]}
    ]}}})));
    let text = reasons(&imported, "GET", "/a/{m}");
    assert!(text.contains("Estilo de serialização sem suporte: m"));
    assert!(text.contains("Estilo de serialização sem suporte: f"));
    assert!(text.contains("Valor composto sem suporte: o"));
    assert!(text.contains("content sem suporte: c"));
    assert_eq!(imported.collection.requests[0].params, "v=1,2");
}

#[test]
fn names_that_would_read_as_disabled_lines_are_reported() {
    let imported = import(&document(json!({"/a": {"post": {
        "parameters": [
            {"name": "# a", "in": "query", "example": "1"},
            {"name": "b", "in": "query", "example": "2"}
        ],
        "requestBody": {"content": {"application/x-www-form-urlencoded": {
            "example": {"# c": "3", "d": "4"}
        }}}
    }}})));
    let request = &imported.collection.requests[0];
    assert_eq!(request.params, "b=2");
    assert_eq!(request.body, "d=4");
    let text = reasons(&imported, "POST", "/a");
    assert!(
        text.contains("Nome de parâmetro sem suporte: # a"),
        "{text}"
    );
    assert!(text.contains("Há campos do formulário"), "{text}");
}

#[test]
fn only_required_parameters_without_a_value_keep_an_empty_line() {
    let mut data = document(json!({"/a": {"get": {"parameters": [
        {"name": "limit", "in": "query"},
        {"name": "page", "in": "query", "required": true},
        {"name": "sort", "in": "query", "example": "asc"},
        {"name": "X-Opcional", "in": "header", "required": false},
        {"name": "X-Obrigatorio", "in": "header", "required": true},
        {"name": "key", "in": "query", "example": "sintetico"},
        {"name": "Cookie", "in": "header", "required": true, "example": "sintetico"}
    ]}}}));
    data["components"] = json!({"securitySchemes": {
        "k": {"type": "apiKey", "in": "query", "name": "key"}
    }});
    let imported = import(&data);
    let request = &imported.collection.requests[0];
    assert_eq!(request.params, "page=\nsort=asc");
    assert_eq!(request.headers, "X-Obrigatorio: \nCookie: ");

    let text = reasons(&imported, "GET", "/a");
    for name in ["limit", "page", "X-Opcional", "X-Obrigatorio"] {
        assert!(text.contains(&format!("Parâmetro sem exemplo: {name}.")));
    }
    for name in ["key", "Cookie"] {
        assert!(text.contains(&format!("Valor de credencial não foi copiado: {name}.")));
    }
}

#[test]
fn credentials_secret_references_and_templates_are_never_copied() {
    let mut data = document(json!({"/a": {"post": {
        "security": [{"b": []}],
        "parameters": [
            {"name": "X-Env", "in": "header", "example": "myhttp-secret://env/HOME"},
            {"name": "q", "in": "query", "example": "{{token}}"},
            {"name": "X-Key", "in": "header", "example": "sintetico-chave"},
            {"name": "Authorization", "in": "header", "example": "Bearer sintetico-token"},
            {"name": "Cookie", "in": "header", "example": "s=sintetico-cookie"}
        ],
        "requestBody": {"content": {"application/json": {
            "example": {"a": "myhttp-secret://keyring/x"}
        }}}
    }}}));
    data["components"] = json!({"securitySchemes": {
        "b": {"type": "http", "scheme": "bearer", "x-token": "sintetico-esquema"},
        "k": {"type": "apiKey", "in": "header", "name": "x-key"}
    }});
    let imported = import(&data);
    let text = serde_json::to_string(&imported.collection).unwrap();
    for forbidden in ["myhttp-secret", "{{token}}", "sintetico"] {
        assert!(!text.contains(forbidden), "copiou {forbidden}");
    }
    assert_eq!(imported.collection.requests[0].auth_value, "{{b}}");
    assert!(reasons(&imported, "POST", "/a").contains("credencial"));
}

#[test]
fn an_authorization_parameter_without_security_is_reported() {
    let imported = import(&document(json!({"/a": {"get": {"parameters": [
        {"name": "Authorization", "in": "header", "example": "Bearer sintetico"},
        {"name": "Accept", "in": "header", "example": "text/plain"}
    ]}}})));
    assert!(reasons(&imported, "GET", "/a").contains("Authorization"));
    assert_eq!(imported.collection.requests[0].headers, "");
}

#[test]
fn form_examples_given_as_text_become_lines() {
    let imported = import(&document(
        json!({"/a": {"post": {"requestBody": {"content": {
            "application/x-www-form-urlencoded": {"example": "a=1&b=x+y&c=%0A&=sem-nome&d="}
        }}}}}),
    ));
    assert_eq!(imported.collection.requests[0].body, "a=1\nb=x y\nd=");
    assert!(reasons(&imported, "POST", "/a").contains("campos do formulário"));
}

#[test]
fn yaml_scalars_keep_their_types() {
    let source = br#"openapi: 3.0.3
servers: [{url: "https://api.test"}]
paths:
  /a:
    post:
      requestBody:
        content:
          application/json:
            example:
              codigo: "007"
              texto: "true"
              pais: NO
              resposta: yes
              ativo: true
              maior: 123456789012345678901234567890
"#;
    let imported = import_openapi(source).unwrap();
    let body: Value = serde_json::from_str(&imported.collection.requests[0].body).unwrap();
    assert_eq!(body["codigo"], "007");
    assert_eq!(body["texto"], "true");
    assert_eq!(body["pais"], "NO");
    assert_eq!(body["resposta"], "yes");
    assert_eq!(body["ativo"], true);
    assert!(!body["maior"].is_null());
}

#[test]
fn api_key_names_cannot_smuggle_secret_references() {
    let mut data = document(json!({"/a": {"get": {"security": [{"k": []}]}}}));
    data["components"] = json!({"securitySchemes": {
        "k": {"type": "apiKey", "in": "query", "name": "myhttp-secret://env/HOME"}
    }});
    let imported = import(&data);
    assert_eq!(imported.collection.requests[0].auth_type, AuthType::None);
    assert!(
        !serde_json::to_string(&imported.collection)
            .unwrap()
            .contains("myhttp-secret")
    );
    assert!(reasons(&imported, "GET", "/a").contains("inválido"));
}

#[test]
fn security_variables_do_not_collide_with_other_variables() {
    let mut data = document(json!({"/a/{token}": {"get": {
        "security": [{"token": []}],
        "parameters": [{"name": "token", "in": "path", "example": "publico"}]
    }}}));
    data["components"] = json!({"securitySchemes": {
        "token": {"type": "http", "scheme": "bearer"},
        "baseUrl": {"type": "http", "scheme": "bearer"}
    }});
    let collection = import(&data).collection;
    let request = &collection.requests[0];
    assert_eq!(request.auth_value, "{{token}}");
    assert_eq!(request.url, "{{baseUrl}}/a/{{token_path}}");
    assert_eq!(collection.variables["token"], "");
    assert_eq!(collection.variables["token_path"], "publico");
    assert_eq!(collection.variables["baseUrl"], "https://api.test");
}

#[test]
fn rejects_old_and_unknown_versions_and_invalid_documents() {
    for (input, expected) in [
        (&b"swagger: 2.0\n"[..], OpenApiError::Swagger2),
        (br#"{"swagger": "2.0"}"#, OpenApiError::Swagger2),
        (br#"{"openapi": "2.0"}"#, OpenApiError::UnsupportedVersion),
        (br#"{"openapi": "3.2.0"}"#, OpenApiError::UnsupportedVersion),
        (
            br#"{"openapi": "3.10.0"}"#,
            OpenApiError::UnsupportedVersion,
        ),
        (b"openapi: 3.1\n", OpenApiError::UnsupportedVersion),
        (b"{}", OpenApiError::NotOpenApi),
        (b"[]", OpenApiError::NotOpenApi),
        (b"a: [", OpenApiError::Invalid),
        (b"\xff\xfe", OpenApiError::Invalid),
    ] {
        assert_eq!(
            import_openapi(input),
            Err(expected),
            "{}",
            String::from_utf8_lossy(input)
        );
    }
    let bom = b"\xef\xbb\xbf{\"openapi\": \"3.1.0\"}";
    assert!(import_openapi(bom).unwrap().report.is_empty());
    let flow = b"{openapi: '3.0.0', paths: {/a: {get: {}}}}";
    assert_eq!(import_openapi(flow).unwrap().report.len(), 1);
}

#[test]
fn expansive_yaml_aliases_do_not_exhaust_memory() {
    let mut bomb = String::from("openapi: 3.0.0\na0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
    for level in 1..10 {
        let previous = vec![format!("*a{}", level - 1); 10].join(", ");
        bomb.push_str(&format!("a{level}: &a{level} [{previous}]\n"));
    }
    assert!(matches!(
        import_openapi(bomb.as_bytes()),
        Err(OpenApiError::Invalid | OpenApiError::TooComplex)
    ));

    // Poucos aliases de um texto grande passam por limites de contagem, não pelo de bytes.
    let large = format!(
        "openapi: 3.0.0\na: &a {}\nb: [{}]\n",
        "x".repeat(1024 * 1024),
        vec!["*a"; 100].join(", ")
    );
    assert_eq!(
        import_openapi(large.as_bytes()),
        Err(OpenApiError::TooComplex)
    );

    let small = b"openapi: 3.0.0\nservers: &s [{url: 'https://api.test'}]\npaths:\n  /a:\n    get: {servers: *s}\n";
    assert_eq!(import_openapi(small).unwrap().report.len(), 1);
}

#[test]
fn enforces_size_depth_operation_and_output_limits() {
    let huge = vec![b' '; MAX_OPENAPI_BYTES + 1];
    assert_eq!(import_openapi(&huge), Err(OpenApiError::TooLarge));

    let deep_json = format!("{}{}", "[".repeat(110), "]".repeat(110));
    assert_eq!(
        import_openapi(deep_json.as_bytes()),
        Err(OpenApiError::TooComplex)
    );
    let deep_yaml = format!(
        "openapi: 3.0.0\na: {}{}\n",
        "[".repeat(110),
        "]".repeat(110)
    );
    assert!(matches!(
        import_openapi(deep_yaml.as_bytes()),
        Err(OpenApiError::Invalid | OpenApiError::TooComplex)
    ));

    // Aninhamento extremo não pode estourar a pilha.
    let abyss = format!("openapi: 3.0.0\na: {}\n", "[".repeat(200_000));
    assert!(import_openapi(abyss.as_bytes()).is_err());

    // Um YAML grande, mas dentro dos limites do núcleo, é aceito.
    let wide = format!("openapi: 3.0.0\nx-lista: [{}]\n", "1,".repeat(300_000));
    assert!(import_openapi(wide.as_bytes()).is_ok());

    let paths: serde_json::Map<String, Value> = (0..2001)
        .map(|index| (format!("/p{index}"), json!({"get": {}})))
        .collect();
    assert_eq!(
        import_openapi(&serde_json::to_vec(&document(paths.into())).unwrap()),
        Err(OpenApiError::TooManyOperations)
    );

    // Referências repetidas ao mesmo exemplo grande também amplificam a saída.
    let paths: serde_json::Map<String, Value> = (0..100)
        .map(|index| {
            let body = json!({"$ref": "#/components/requestBodies/B"});
            (format!("/p{index}"), json!({"post": {"requestBody": body}}))
        })
        .collect();
    let mut data = document(paths.into());
    data["components"] = json!({"requestBodies": {"B": {"content": {
        "text/plain": {"example": "x".repeat(1024 * 1024)}
    }}}});
    assert_eq!(
        import_openapi(&serde_json::to_vec(&data).unwrap()),
        Err(OpenApiError::OutputTooLarge)
    );
}
