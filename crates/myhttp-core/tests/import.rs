use std::collections::BTreeSet;

use myhttp_core::{
    AuthType, BodyType, ImportError, ImportedItem, Workspace, import_postman, import_postman_value,
};
use serde_json::json;
use tempfile::tempdir;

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
        BTreeSet::from(["Scripts".to_string(), "Corpo incompatível".to_string()])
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
    assert_eq!(edit.params, "a=1");
    assert_eq!(edit.headers, "Accept: application/json");
    assert_eq!(edit.body_type, BodyType::Json);
    assert_eq!(edit.body, "{}");
    assert_eq!(edit.auth_type, AuthType::Bearer);
    assert_eq!(edit.auth_value, "{{token}}");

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
        "event": [{"listen": "prerequest"}],
        "auth": {
            "type": "basic",
            "basic": {"username": "alice", "password": "secret"}
        },
        "item": [{
            "name": "V1",
            "event": [{"listen": "test"}],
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
        BTreeSet::from([
            "Scripts".to_string(),
            "Autenticação incompatível".to_string()
        ])
    );
    let ImportedItem::Collection(collection) = imported.item else {
        panic!("deveria importar como coleção");
    };
    assert_eq!(collection.requests.len(), 4);

    let r0 = &collection.requests[0];
    assert_eq!(r0.folder, "V1 / Admin");
    assert_eq!(r0.auth_type, AuthType::Basic);
    assert_eq!(r0.auth_name, "alice");
    assert_eq!(r0.auth_value, "secret");
    assert_eq!(r0.body_type, BodyType::Form);
    assert_eq!(r0.body, "k1=v1\nnum=7");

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
    assert!(imported.notes.is_empty());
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
