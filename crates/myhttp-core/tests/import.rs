use std::collections::BTreeSet;

use myhttp_core::{
    AuthType, BodyType, Collection, Duplicate, FieldKind, ImportError, ImportIssue, ImportNote,
    ImportedItem, NoteScope, PreparedRequest, ReimportError, Workspace, import_postman,
    import_postman_value,
};
use serde_json::{Value, json};
use tempfile::tempdir;

const COLLECTION_FIXTURE: &[u8] = include_bytes!("fixtures/postman-colecao.json");
const ENVIRONMENT_FIXTURE: &[u8] = include_bytes!("fixtures/postman-ambiente.json");

fn note(scope: NoteScope, path: &str, issue: ImportIssue) -> ImportNote {
    ImportNote {
        scope,
        path: path.to_owned(),
        issue,
    }
}

fn collection_from(data: &Value) -> Collection {
    match import_postman_value(data).unwrap().item {
        ImportedItem::Collection(collection) => collection,
        ImportedItem::Environment(_) => panic!("coleção esperada"),
    }
}

fn prepare(collection: &Collection, name: &str) -> PreparedRequest {
    let request = collection
        .requests
        .iter()
        .find(|request| request.name == name)
        .unwrap();
    let workspace = Workspace {
        collections: vec![collection.clone()],
        ..Workspace::default()
    };
    workspace.prepare(&request.id).unwrap()
}

fn header<'a>(request: &'a PreparedRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.to_str().unwrap())
}

#[test]
fn nested_collection_migrates_request_details_and_notes() {
    let data = json!({
        "info": {"name": "Coleção"},
        "auth": {"type": "bearer", "bearer": [{"key": "token", "value": "{{token}}"}]},
        "variable": [{"key": "baseUrl", "value": "http://localhost:8080"}],
        "item": [{
            "name": "Pasta",
            "item": [{
                "name": "Editar",
                "event": [{"listen": "test", "script": {"exec": ["throw Error()"]}}],
                "request": {
                    "method": "PUT",
                    "url": {
                        "raw": "{{baseUrl}}/items/:id?a=1&hidden=2",
                        "query": [
                            {"key": "a", "value": "1"},
                            {"key": "hidden", "value": "2", "disabled": true}
                        ],
                        "variable": [{"key": "id", "value": "42"}]
                    },
                    "body": {
                        "mode": "raw",
                        "raw": "{}",
                        "options": {"raw": {"language": "json"}}
                    },
                    "header": [{"key": "Accept", "value": "application/json"}]
                }
            }, {
                "name": "Público",
                "request": {"url": "{{baseUrl}}", "auth": {"type": "noauth"}}
            }, {
                "name": "Upload",
                "request": {"url": "{{baseUrl}}", "body": {"mode": "formdata"}}
            }]
        }]
    });

    let imported = import_postman_value(&data).unwrap();
    assert_eq!(
        imported.notes,
        [
            note(
                NoteScope::Request,
                "Pasta / Editar",
                ImportIssue::DisabledScripts
            ),
            note(
                NoteScope::Request,
                "Pasta / Upload",
                ImportIssue::UnsupportedBody("form-data")
            ),
        ]
    );
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("deveria importar como coleção");
    };
    assert_eq!(collection.name, "Coleção");
    assert_eq!(collection.id.len(), 32);
    assert_eq!(collection.requests.len(), 3);

    let edit = &collection.requests[0];
    assert_eq!(edit.folder, "Pasta");
    assert_eq!(edit.method, "PUT");
    assert_eq!(edit.url, "{{baseUrl}}/items/42");
    assert_eq!(edit.params, "a=1\n# hidden=2");
    assert_eq!(edit.headers, "Accept: application/json");
    assert_eq!(edit.body_type, BodyType::Json);
    assert_eq!(edit.body, "{}");
    assert_eq!(edit.auth_type, AuthType::Inherit);
    assert_eq!(edit.auth_value, "");
    assert_eq!(collection.auth_type, AuthType::Bearer);
    assert_eq!(collection.auth_value, "{{token}}");

    assert_eq!(collection.requests[1].auth_type, AuthType::None);
    assert_eq!(collection.requests[2].body_type, BodyType::None);

    let mut env_vars = collection.variables.clone();
    env_vars.insert("token".into(), "teste".into());
    let workspace = Workspace {
        collections: vec![collection.clone()],
        environments: vec![myhttp_core::Environment {
            id: "env".into(),
            name: "Local".into(),
            variables: env_vars,
            extra: Default::default(),
        }],
        active_environment: "env".into(),
        ..Workspace::default()
    };

    let prepared = workspace.prepare(&edit.id).unwrap();
    assert_eq!(prepared.url.as_str(), "http://localhost:8080/items/42?a=1");
    assert!(
        prepared
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value == "Bearer teste")
    );
}

#[test]
fn imports_all_auth_modes_body_modes_and_nested_folders() {
    let data = json!({
        "info": {"name": "API"},
        "event": [{"listen": "prerequest", "script": {"exec": ["console.log('colecao')"]}}],
        "auth": {
            "type": "basic",
            "basic": {"username": "alice", "password": "secret"}
        },
        "item": [{
            "name": "V1",
            "event": [{"listen": "test", "script": {"exec": ["console.log('pasta')"]}}],
            "item": [{
                "name": "Admin",
                "item": [{
                    "name": "Herdada Basic",
                    "request": {
                        "method": "POST",
                        "url": "https://api.example.com/admin",
                        "body": {
                            "mode": "urlencoded",
                            "urlencoded": [
                                {"key": "k1", "value": "v1"},
                                {"key": "skip", "value": "no", "enabled": false},
                                {"key": "num", "value": 7}
                            ]
                        }
                    }
                }, {
                    "name": "API Key Header",
                    "request": {
                        "url": "https://api.example.com/key-header",
                        "auth": {
                            "type": "apikey",
                            "apikey": [
                                {"key": "key", "value": "X-API-Key"},
                                {"key": "value", "value": "abc"},
                                {"key": "in", "value": "header"}
                            ]
                        },
                        "body": {"mode": "raw", "raw": "plain"}
                    }
                }, {
                    "name": "API Key Query",
                    "request": {
                        "url": "https://api.example.com/key-query",
                        "auth": {
                            "type": "apikey",
                            "apikey": {"key": "api_key", "value": "xyz", "in": "query"}
                        },
                        "body": {
                            "mode": "raw",
                            "raw": "disabled body",
                            "disabled": true
                        }
                    }
                }, {
                    "name": "OAuth2",
                    "request": {
                        "url": "https://api.example.com/oauth",
                        "auth": {"type": "oauth2"}
                    }
                }]
            }]
        }]
    });

    let imported = import_postman(&serde_json::to_vec(&data).unwrap()).unwrap();
    assert_eq!(
        imported.notes,
        [
            note(NoteScope::Collection, "API", ImportIssue::Scripts),
            note(NoteScope::Folder, "V1", ImportIssue::Scripts),
            note(
                NoteScope::Request,
                "V1 / Admin / API Key Query",
                ImportIssue::DisabledBody
            ),
            note(
                NoteScope::Request,
                "V1 / Admin / OAuth2",
                ImportIssue::UnsupportedAuth("oauth2")
            ),
        ]
    );
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("deveria importar como coleção");
    };
    assert_eq!(collection.requests.len(), 4);
    assert_eq!(collection.auth_type, AuthType::Basic);
    assert_eq!(collection.auth_name, "alice");
    assert_eq!(collection.auth_value, "secret");

    let r0 = &collection.requests[0];
    assert_eq!(r0.folder, "V1 / Admin");
    assert_eq!(r0.auth_type, AuthType::Inherit);
    assert_eq!(r0.auth_name, "");
    assert_eq!(r0.auth_value, "");
    assert_eq!(r0.body_type, BodyType::Form);
    assert_eq!(r0.body, "k1=v1\n# skip=no\nnum=7");

    let r1 = &collection.requests[1];
    assert_eq!(r1.auth_type, AuthType::ApiHeader);
    assert_eq!(r1.auth_name, "X-API-Key");
    assert_eq!(r1.auth_value, "abc");
    assert_eq!(r1.body_type, BodyType::Text);
    assert_eq!(r1.body, "plain");

    let r2 = &collection.requests[2];
    assert_eq!(r2.auth_type, AuthType::ApiQuery);
    assert_eq!(r2.auth_name, "api_key");
    assert_eq!(r2.auth_value, "xyz");
    assert_eq!(r2.body_type, BodyType::None);
    assert_eq!(r2.body, "");

    let r3 = &collection.requests[3];
    assert_eq!(r3.auth_type, AuthType::None);
}

#[test]
fn handles_structured_urls_path_variables_string_requests_and_defaults() {
    let data = json!({
        "variable": [
            {"key": "count", "value": 10},
            {"key": "flag", "value": true},
            {"key": "empty", "value": null}
        ],
        "item": [
            {
                "request": "https://example.com/ping"
            },
            {
                "name": "Structured",
                "request": {
                    "url": {
                        "protocol": "https",
                        "host": ["api", "example", "com"],
                        "port": "8443",
                        "path": ["v1", ":id", ":id", ":identifier"],
                        "query": [{"key": "q", "value": "rust"}],
                        "variable": [{"key": "id", "value": "99"}]
                    },
                    "header": "X-Raw: 1\nX-Two: 2"
                }
            },
            {
                "name": "FragmentPreserved",
                "request": {
                    "url": {
                        "raw": "https://example.com/users/:id/:id/:identifier?old=1#section",
                        "query": [{"key": "page", "value": 2}],
                        "variable": [{"key": "id", "value": "7"}]
                    }
                }
            },
            {
                "name": "HostOnly",
                "request": {
                    "url": {
                        "protocol": "http",
                        "host": "localhost",
                        "port": 3000
                    }
                }
            }
        ]
    });

    let imported = import_postman_value(&data).unwrap();
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("deveria importar como coleção");
    };
    assert_eq!(collection.name, "Coleção importada");
    assert_eq!(collection.variables.get("count").unwrap(), "10");
    assert_eq!(collection.variables.get("flag").unwrap(), "true");
    assert_eq!(collection.variables.get("empty").unwrap(), "");

    let ping = &collection.requests[0];
    assert_eq!(ping.name, "Sem nome");
    assert_eq!(ping.method, "GET");
    assert_eq!(ping.url, "https://example.com/ping");

    let structured = &collection.requests[1];
    assert_eq!(
        structured.url,
        "https://api.example.com:8443/v1/99/99/:identifier"
    );
    assert_eq!(structured.params, "q=rust");
    assert_eq!(structured.headers, "X-Raw: 1\nX-Two: 2");

    let fragment = &collection.requests[2];
    assert_eq!(
        fragment.url,
        "https://example.com/users/7/7/:identifier#section"
    );
    assert_eq!(fragment.params, "page=2");

    let host_only = &collection.requests[3];
    assert_eq!(host_only.url, "http://localhost:3000");

    let ids: BTreeSet<_> = std::iter::once(collection.id.as_str())
        .chain(collection.requests.iter().map(|r| r.id.as_str()))
        .collect();
    assert_eq!(ids.len(), 5);
}

#[test]
fn report_label_cuts_query_before_removing_url_user() {
    let data = json!({"item": [{
        "name": "https://ana:SEGREDO@api.example/a?email=ana@example.com&token=SEGREDO",
        "event": [{"listen": "test", "script": {"exec": ["throw Error()"]}}],
        "request": "https://example.com"
    }]});
    let imported = import_postman_value(&data).unwrap();
    assert_eq!(
        imported.notes,
        [note(
            NoteScope::Request,
            "https://api.example/a",
            ImportIssue::DisabledScripts
        )]
    );
}

#[test]
fn keeps_already_encoded_query_in_the_url() {
    let data = json!({
        "variable": [{"key": "meu termo", "value": "café"}],
        "item": [{"name": "Busca", "request": {"url": {
            "raw": "https://example.com/u/:id?velho=1#topo",
            "query": [
                {"key": "email", "value": "ana%2Btag@example.com"},
                {"key": "q", "value": "a+b c&d#e"},
                {"key": "v", "value": "{{ meu termo }}"},
                {"key": "volta", "value": "/:id"},
                {"key": "off", "value": "SEGREDO", "disabled": true}
            ],
            "variable": [{"key": "id", "value": "7"}]
        }}}]
    });
    let collection = collection_from(&data);
    let request = &collection.requests[0];
    // Só as linhas ativas vão para a URL: a desativada continua fora do envio.
    assert_eq!(request.params, "# off=SEGREDO");
    assert_eq!(
        request.url,
        "https://example.com/u/7?email=ana%2Btag@example.com&q=a+b%20c%26d%23e&v={{ meu termo }}&volta=/:id#topo"
    );
    assert_eq!(
        prepare(&collection, "Busca").url.as_str(),
        "https://example.com/u/7?email=ana%2Btag@example.com&q=a+b%20c%26d%23e&v=caf%C3%A9&volta=/:id"
    );
}

#[test]
fn imports_local_environments_and_filters_disabled_values() {
    let scoped = json!({
        "name": "Dev",
        "_postman_variable_scope": "environment",
        "values": [
            {"key": "token", "value": "test", "enabled": true},
            {"key": "off", "value": "other", "enabled": false},
            {"key": "disabled", "value": "skip", "disabled": true}
        ]
    });
    let imported = import_postman_value(&scoped).unwrap();
    assert_eq!(
        imported.notes,
        [note(
            NoteScope::Environment,
            "Dev",
            ImportIssue::Disabled(FieldKind::Variables, 2)
        )]
    );
    let ImportedItem::Environment(env) = imported.item else {
        panic!("deveria importar como ambiente");
    };
    assert_eq!(env.name, "Dev");
    assert_eq!(env.id.len(), 32);
    assert_eq!(env.variables.len(), 1);
    assert_eq!(env.variables.get("token").unwrap(), "test");

    let values_only = json!({
        "values": [{"key": "host", "value": "https://example.com"}]
    });
    let imported_fallback = import_postman_value(&values_only).unwrap();
    let ImportedItem::Environment(env_fallback) = imported_fallback.item else {
        panic!("deveria importar como ambiente");
    };
    assert_eq!(env_fallback.name, "Ambiente importado");
    assert_eq!(
        env_fallback.variables.get("host").unwrap(),
        "https://example.com"
    );
}

#[test]
fn rejects_invalid_and_unsupported_postman_inputs() {
    assert_eq!(import_postman(b"{"), Err(ImportError::InvalidJson));
    assert_eq!(import_postman(b"[]"), Err(ImportError::NotObject));
    assert_eq!(
        import_postman(br#"{"name": "nada"}"#),
        Err(ImportError::UnsupportedFormat)
    );
}

#[test]
fn imported_collection_and_environment_round_trip_with_prepared_equivalence() {
    let collection_json = br#"{
        "info": {"name": "Pedidos"},
        "variable": [{"key": "host", "value": "https://fallback.invalid"}],
        "item": [{
            "name": "Vendas",
            "item": [{
                "name": "Criar",
                "request": {
                    "method": "POST",
                    "url": "{{host}}/orders/:orderId?dry=1#top",
                    "header": [{"key": "X-Client", "value": "myhttp"}],
                    "body": {
                        "mode": "raw",
                        "raw": "{\"item\":\"{{item}}\"}",
                        "options": {"raw": {"language": "json"}}
                    },
                    "auth": {
                        "type": "apikey",
                        "apikey": {"key": "key", "value": "{{apiKey}}", "in": "query"}
                    }
                }
            }]
        }]
    }"#;
    let env_json = r#"{
        "name": "Produção",
        "_postman_variable_scope": "environment",
        "values": [
            {"key": "host", "value": "https://api.example.com"},
            {"key": "item", "value": "café"},
            {"key": "apiKey", "value": "segredo"}
        ]
    }"#
    .as_bytes();
    let ImportedItem::Collection(collection) = import_postman(collection_json).unwrap().item else {
        panic!("coleção esperada");
    };
    let ImportedItem::Environment(environment) = import_postman(env_json).unwrap().item else {
        panic!("ambiente esperado");
    };
    let request_id = collection.requests[0].id.clone();
    let workspace = Workspace {
        collections: vec![collection],
        environments: vec![environment.clone()],
        active_environment: environment.id,
        ..Workspace::default()
    };
    let before = workspace.prepare(&request_id).unwrap();

    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    workspace.save(&path).unwrap();
    let reloaded = Workspace::load(&path).unwrap();
    assert_eq!(reloaded, workspace);
    let after = reloaded.prepare(&request_id).unwrap();
    assert_eq!(before, after);
}

#[test]
fn fixture_keeps_scopes_common_bodies_and_reports_each_item() {
    let imported = import_postman(COLLECTION_FIXTURE).unwrap();
    // O nome do item é uma URL com usuário e consulta, cortados no relatório.
    let named = "Arquivos / https://exemplo.invalid/a";
    assert_eq!(
        imported.notes,
        [
            note(
                NoteScope::Collection,
                "Loja sintética",
                ImportIssue::Scripts
            ),
            note(
                NoteScope::Collection,
                "Loja sintética",
                ImportIssue::Disabled(FieldKind::Variables, 1)
            ),
            note(NoteScope::Folder, "Pedidos", ImportIssue::Scripts),
            note(
                NoteScope::Request,
                "Pedidos / Listar",
                ImportIssue::Examples(1)
            ),
            note(
                NoteScope::Request,
                "Pedidos / Público",
                ImportIssue::DisabledScripts
            ),
            note(
                NoteScope::Folder,
                "Arquivos",
                ImportIssue::UnsupportedAuth("oauth2")
            ),
            note(
                NoteScope::Request,
                "Arquivos / Enviar",
                ImportIssue::UnsupportedBody("form-data com arquivo")
            ),
            note(
                NoteScope::Request,
                "Arquivos / Binário",
                ImportIssue::UnsupportedBody("binário")
            ),
            note(
                NoteScope::Request,
                "Arquivos / Consulta",
                ImportIssue::UnsupportedBody("GraphQL")
            ),
            note(
                NoteScope::Request,
                "Arquivos / Consulta",
                ImportIssue::UnsupportedAuth("tipo desconhecido")
            ),
            note(NoteScope::Request, named, ImportIssue::DisabledBody),
        ]
    );
    let text: Vec<String> = imported.notes.iter().map(ToString::to_string).collect();
    assert!(!text.join("\n").contains("SEGREDO"));
    assert!(!format!("{imported:?}").contains("SEGREDO"));

    let ImportedItem::Collection(collection) = imported.item else {
        panic!("coleção esperada");
    };
    let paths: Vec<_> = collection.folders.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["Pedidos", "Arquivos"]);
    assert_eq!(collection.folders[0].auth_type, AuthType::Basic);
    assert_eq!(collection.folders[0].variables["versao"], "v2");
    assert_eq!(collection.folders[1].auth_type, AuthType::None);
    assert!(!collection.variables.contains_key("antiga"));

    // Itens desativados de cabeçalhos, parâmetros e formulários viram linhas desativadas.
    let request = |name: &str| collection.requests.iter().find(|r| r.name == name).unwrap();
    assert_eq!(
        request("Listar").params,
        "pagina=1\n# chave=SEGREDO-parametro"
    );
    assert_eq!(
        request("Listar").headers,
        "Accept: application/json\n# X-Antigo: SEGREDO-cabecalho"
    );
    assert_eq!(request("Formulário").body, "a=1\n# senha=SEGREDO-campo");

    // Scripts de coleção e pasta não chegam ao workspace. O da requisição chega comentado.
    let workspace = Workspace {
        collections: vec![collection.clone()],
        ..Workspace::default()
    };
    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    workspace.save(&path).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("// SCRIPT-requisicao()"), "script comentado");
    for absent in [
        "SCRIPT-colecao",
        "SCRIPT-pasta",
        "EXEMPLO-",
        "SEGREDO-variavel-desativada",
        "SEGREDO-oauth",
        "SEGREDO-caminho",
        "SEGREDO-binario",
        "SEGREDO-corpo-desativado",
    ] {
        assert!(!saved.contains(absent), "{absent}");
    }

    let list = prepare(&collection, "Listar");
    assert_eq!(
        list.url.as_str(),
        "http://localhost:8080/v2/pedidos?pagina=1"
    );
    assert_eq!(
        header(&list, "authorization"),
        Some("Basic YW5hOlNFR1JFRE8tcGFzdGE=")
    );
    assert_eq!(header(&list, "x-antigo"), None);
    assert_eq!(
        header(&prepare(&collection, "Público"), "authorization"),
        None
    );
    let xml = prepare(&collection, "Nota XML");
    assert_eq!(header(&xml, "content-type"), Some("application/xml"));
    assert_eq!(xml.body.as_deref(), Some(b"<nota/>".as_slice()));
    let json_body = prepare(&collection, "Criar");
    assert_eq!(header(&json_body, "content-type"), Some("application/json"));
    let form = prepare(&collection, "Formulário");
    assert_eq!(form.body.as_deref(), Some(b"a=1".as_slice()));
    // Autenticação sem suporte não pode cair na credencial da coleção.
    for name in ["Enviar", "Binário", "Consulta"] {
        let request = prepare(&collection, name);
        assert_eq!(header(&request, "authorization"), None, "{name}");
        assert!(request.body.is_none(), "{name}");
    }
}

#[test]
fn folder_names_never_merge_or_nest_credentials() {
    let secured = |name: &str, token: &str| {
        json!({
            "name": name,
            "auth": {"type": "bearer", "bearer": {"token": token}},
            "item": [{"name": token, "request": "https://example.com"}]
        })
    };
    let data = json!({"item": [
        secured("A", "um"),
        secured("A", "dois"),
        {"name": "A / B", "item": [{"name": "solta", "request": "https://example.com"}]},
        secured(" A (2) ", "tres"),
        {"name": "Vazia", "item": [], "variable": [{"key": "v", "value": "1"}]},
        {"name": "GET /users", "item": []}
    ]});
    let imported = import_postman_value(&data).unwrap();
    assert_eq!(
        imported.notes,
        [
            note(NoteScope::Folder, "A (2)", ImportIssue::RenamedFolder),
            note(NoteScope::Folder, "A/B", ImportIssue::RenamedFolder),
            note(NoteScope::Folder, "A (2) (2)", ImportIssue::RenamedFolder),
        ]
    );
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("coleção esperada");
    };
    let paths: Vec<_> = collection.folders.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        ["A", "A (2)", "A/B", "A (2) (2)", "Vazia", "GET /users"]
    );
    for (name, expected) in [
        ("um", Some("Bearer um")),
        ("dois", Some("Bearer dois")),
        ("tres", Some("Bearer tres")),
        ("solta", None),
    ] {
        assert_eq!(
            header(&prepare(&collection, name), "authorization"),
            expected
        );
    }
}

#[test]
fn reports_ignored_items_and_keeps_text_headers_enabled() {
    let mut folder = json!({"name": "fundo", "item": []});
    for _ in 0..128 {
        folder = json!({"name": "n", "item": [folder]});
    }
    let data = json!({"item": [
        7,
        {"name": "sem requisição"},
        {
            "name": "texto\u{1b}[31m",
            "variable": [{"key": "local", "value": "1"}],
            "event": [{"listen": "test", "script": {"exec": ["throw Error()"]}}],
            "request": {"url": "https://example.com", "header": "X-A: 1\n//X-B: 2"}
        },
        folder
    ]});
    let imported = import_postman_value(&data).unwrap();
    let issues: Vec<_> = imported.notes.iter().map(|n| n.issue).collect();
    assert_eq!(
        issues,
        [
            ImportIssue::InvalidItem,
            ImportIssue::InvalidItem,
            ImportIssue::DisabledScripts,
            ImportIssue::TooDeep,
        ]
    );
    assert_eq!(imported.notes[2].path, "texto[31m");
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("coleção esperada");
    };
    assert_eq!(collection.requests.len(), 1);
    assert_eq!(collection.requests[0].headers, "X-A: 1\n# X-B: 2");
    assert_eq!(collection.requests[0].variables["local"], "1");
}

#[test]
fn request_scripts_are_kept_commented_and_never_run() {
    let data = json!({"item": [{
        "name": "Pedido",
        "event": [
            {"listen": "prerequest", "script": {"exec": ["const a = 1;", "", "b()"]}},
            {"listen": "test", "script": {"exec": "pm.test('ok', () => {})\r\nc();\u{2028}d();"}},
            {"listen": "test", "disabled": true, "script": {"exec": ["nao_entra()"]}}
        ],
        "request": "https://example.com"
    }]});
    let imported = import_postman_value(&data).unwrap();
    assert_eq!(
        imported.notes,
        [note(
            NoteScope::Request,
            "Pedido",
            ImportIssue::DisabledScripts
        )]
    );
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("coleção esperada");
    };
    let request = &collection.requests[0];
    assert_eq!(request.script_before, "// const a = 1;\n//\n// b()");
    assert_eq!(
        request.script_after,
        "// pm.test('ok', () => {})\n// c();\n// d();"
    );
    assert!(!request.script_before.contains("nao_entra"));
    assert!(!request.script_after.contains("nao_entra"));
}

#[test]
fn postman_joins_active_events_and_reports_unknown_listen() {
    let data = json!({"item": [{
        "name": "Pedido",
        "event": [
            {"listen": "test", "script": {"exec": "primeiro()"}},
            {"listen": "outro", "script": {"exec": "desconhecido()"}},
            {"listen": "test", "script": {"exec": ["segundo()"]}}
        ],
        "request": "https://example.com"
    }]});
    let imported = import_postman_value(&data).unwrap();
    assert_eq!(
        imported.notes,
        [
            note(NoteScope::Request, "Pedido", ImportIssue::DisabledScripts),
            note(NoteScope::Request, "Pedido", ImportIssue::Scripts),
        ]
    );
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("coleção esperada");
    };
    assert!(collection.requests[0].script_before.is_empty());
    assert_eq!(
        collection.requests[0].script_after,
        "// primeiro()\n// segundo()"
    );
}

#[test]
fn empty_postman_scripts_do_not_warn_at_any_level() {
    let data = json!({
        "event": [{"listen": "prerequest", "script": {"exec": [""]}}, {"listen": "test"}],
        "item": [{
            "name": "Pasta",
            "event": [{"listen": "test", "script": {"exec": ["  "]}}],
            "item": [{
                "name": "Pedido",
                "event": [
                    {"listen": "test", "script": {"exec": []}},
                    {"listen": "prerequest", "script": {"exec": "\n"}}
                ],
                "request": "https://example.com"
            }]
        }]
    });
    let imported = import_postman_value(&data).unwrap();
    assert!(imported.notes.is_empty(), "{:?}", imported.notes);
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("coleção esperada");
    };
    assert!(collection.requests[0].script_before.is_empty());
    assert!(collection.requests[0].script_after.is_empty());
}

#[test]
fn script_secret_references_are_removed_like_other_fields() {
    let data = json!({"item": [{
        "name": "Pedido",
        "event": [{"listen": "test", "script": {"exec": [
            "const t = \"myhttp-secret://sessao/token\";"
        ]}}],
        "request": "https://example.com"
    }]});
    let imported = import_postman_value(&data).unwrap();
    assert_eq!(
        imported.notes,
        [
            note(NoteScope::Request, "Pedido", ImportIssue::DisabledScripts),
            note(
                NoteScope::Request,
                "Pedido",
                ImportIssue::SecretReference(FieldKind::Scripts, 1)
            ),
        ]
    );
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("coleção esperada");
    };
    assert_eq!(collection.requests[0].script_after, "// const t = \"\";");
}

#[test]
fn text_headers_keep_disabled_lines_and_report_what_has_no_pair() {
    let data = json!({"item": [{"name": "Texto", "request": {
        "url": "https://example.com",
        "header": "X-A: 1\r\n// X-B: {{ausente}}\r\n//comentário\r\n# X-C: 3\r\n//Content-Type: a/b\r\n",
        "body": {"mode": "raw", "raw": "<a/>", "options": {"raw": {"language": "xml"}}}
    }}]});
    let imported = import_postman_value(&data).unwrap();
    assert_eq!(
        imported.notes,
        [note(
            NoteScope::Request,
            "Texto",
            ImportIssue::IncompatibleFields(FieldKind::Headers, 2)
        )]
    );
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("coleção esperada");
    };
    assert_eq!(
        collection.requests[0].headers,
        "X-A: 1\n# X-B: {{ausente}}\n# Content-Type: a/b\nContent-Type: application/xml"
    );
    let prepared = prepare(&collection, "Texto");
    assert_eq!(header(&prepared, "content-type"), Some("application/xml"));
    assert_eq!(header(&prepared, "x-b"), None);
}

#[test]
fn disabled_rows_survive_the_encoded_query_and_unrepresentable_names_are_reported() {
    let data = json!({"item": [{"name": "Consulta", "request": {
        "url": {
            "raw": "https://example.com/a",
            "query": [
                {"key": "antes", "value": "{{ausente}}", "disabled": true},
                {"key": "q", "value": "a%20b"},
                {"key": "depois", "value": "x+y=:z", "disabled": true},
                {"key": "# ativo", "value": "1"},
                {"key": "# guardado", "value": "", "disabled": true}
            ]
        },
        "header": [
            {"key": "X-Um", "value": "1"},
            {"key": "X-Um", "value": "1"},
            {"key": "X-Vazio", "value": "", "disabled": true}
        ]
    }}]});
    let imported = import_postman_value(&data).unwrap();
    assert_eq!(
        imported.notes,
        [note(
            NoteScope::Request,
            "Consulta",
            ImportIssue::IncompatibleFields(FieldKind::Params, 1)
        )]
    );
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("coleção esperada");
    };
    let request = &collection.requests[0];
    assert_eq!(request.url, "https://example.com/a?q=a%20b");
    assert_eq!(
        request.params,
        "# antes={{ausente}}\n# depois=x+y=:z\n# # guardado="
    );
    assert_eq!(request.headers, "X-Um: 1\nX-Um: 1\n# X-Vazio: ");
    assert_eq!(
        prepare(&collection, "Consulta").url.as_str(),
        "https://example.com/a?q=a%20b"
    );
}

#[test]
fn reimport_lists_duplicates_without_changing_and_applies_only_the_selection() {
    let data = json!({
        "info": {"name": "Loja"},
        "auth": {"type": "bearer", "bearer": {"token": "t"}},
        "variable": [{"key": "host", "value": "https://example.com"}],
        "item": [
            {"name": "A", "item": [
                {"name": "Um", "request": "{{host}}/1"},
                {"name": "Interna", "item": [{"name": "Dois", "request": "{{host}}/2"}]}
            ]},
            {"name": "B", "item": [{"name": "Três", "request": "{{host}}/3"}]}
        ]
    });
    let first = collection_from(&data);
    let mut workspace = Workspace {
        collections: vec![first.clone()],
        ..Workspace::default()
    };
    let mut changed = data.clone();
    changed["item"][1]["item"][0]["request"] = json!("{{host}}/novo");
    let second = collection_from(&changed);
    let imported = ImportedItem::Collection(second.clone());

    let before = workspace.clone();
    let duplicates = workspace.find_duplicates(&imported);
    let expected: Vec<_> = (0..2)
        .map(|index| Duplicate {
            imported_id: second.requests[index].id.clone(),
            existing_id: first.requests[index].id.clone(),
            collection_id: Some(first.id.clone()),
        })
        .collect();
    assert_eq!(duplicates, expected);
    assert_eq!(workspace, before);

    let unknown = BTreeSet::from([second.requests[0].id.clone(), "outro".to_string()]);
    assert_eq!(
        workspace.apply_import(&imported, &unknown),
        Err(ReimportError::UnknownSelection)
    );
    assert_eq!(
        workspace.apply_import(&imported, &BTreeSet::new()),
        Ok(None)
    );
    assert_eq!(workspace, before);

    let selected = BTreeSet::from([second.requests[1].id.clone()]);
    let applied = workspace
        .apply_import(&imported, &selected)
        .unwrap()
        .unwrap();
    workspace.apply_import(&imported, &selected).unwrap();
    assert_eq!(workspace.collections.len(), 3);
    assert_eq!(workspace.collections[0], first);

    let copy = &workspace.collections[1];
    assert_eq!(copy.id, applied);
    assert_eq!(copy.requests.len(), 1);
    assert_eq!(copy.requests[0].name, "Dois");
    let paths: Vec<_> = copy.folders.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["A", "A / Interna"]);
    let prepared = workspace.prepare(&copy.requests[0].id).unwrap();
    assert_eq!(prepared.url.as_str(), "https://example.com/2");
    assert_eq!(header(&prepared, "authorization"), Some("Bearer t"));

    let ids: Vec<_> = workspace.collections[1..]
        .iter()
        .chain([&second])
        .flat_map(|c| {
            std::iter::once(&c.id)
                .chain(c.folders.iter().filter(|f| f.path == "A").map(|f| &f.id))
                .chain(
                    c.requests
                        .iter()
                        .filter(|r| r.name == "Dois")
                        .map(|r| &r.id),
                )
        })
        .collect();
    assert_eq!(ids.len(), 9);
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 9);
}

#[test]
fn reimport_reviews_environments_by_name_without_activating() {
    let import = || import_postman(ENVIRONMENT_FIXTURE).unwrap();
    let first = import();
    assert_eq!(
        first.notes,
        [note(
            NoteScope::Environment,
            "Local sintético",
            ImportIssue::Disabled(FieldKind::Variables, 1)
        )]
    );
    let second = import().item;
    let ImportedItem::Environment(environment) = &second else {
        panic!("ambiente esperado");
    };
    let mut workspace = Workspace::default();
    assert!(workspace.find_duplicates(&second).is_empty());

    let selected = BTreeSet::from([environment.id.clone()]);
    let applied = workspace.apply_import(&second, &selected).unwrap().unwrap();
    assert_ne!(applied, environment.id);
    assert_eq!(workspace.active_environment, "");
    assert_eq!(workspace.environments[0].variables, environment.variables);
    assert_eq!(
        workspace.find_duplicates(&second),
        [Duplicate {
            imported_id: environment.id.clone(),
            existing_id: applied,
            collection_id: None,
        }]
    );
}
