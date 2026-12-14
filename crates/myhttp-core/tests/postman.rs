use myhttp_core::{ImportError, ImportWarning, ImportedItem, Workspace, import_postman};

const COLLECTION: &[u8] = br#"{
  "info": {
    "name": "API da loja",
    "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
  },
  "variable": [
    {"key": "baseUrl", "value": "http://localhost:8080"},
    {"key": "token", "value": "sintetico"},
    {"key": "skip", "value": "off", "enabled": false}
  ],
  "auth": {"type":"bearer", "bearer":[{"key":"token", "value":"{{token}}"}]},
  "item": [{
    "name": "Catalogo",
    "item": [{
      "name": "Itens",
      "item": [{
        "name": "Editar",
        "event": [{"listen":"test", "script":{"exec":["throw Error()"]}}],
        "request": {
          "method": "PUT",
          "url": {
            "raw": "{{baseUrl}}/items/:id?a=1&hidden=2#local",
            "query": [
              {"key":"a","value":"1"}, {"key":"a","value":"2"},
              {"key":"hidden","value":"2","disabled":true}
            ],
            "variable":[{"key":"id","value":42}]
          },
          "header":[{"key":"Accept","value":"application/json"}],
          "body":{"mode":"raw","raw":"{}","options":{"raw":{"language":"json"}}}
        }
      }, {
        "name":"Publico",
        "request":{"url":"{{baseUrl}}","auth":{"type":"noauth"}}
      }, {
        "name":"Upload",
        "request":{"url":"{{baseUrl}}","auth":{"type":"oauth2"},"body":{"mode":"formdata"}}
      }, {
        "name":"Ignorado"
      }]
    }]
  }]
}"#;

#[test]
fn imports_nested_collection_as_preparable_requests() {
    let imported = import_postman(COLLECTION).unwrap();
    assert_eq!(
        imported.warnings.into_iter().collect::<Vec<_>>(),
        [
            ImportWarning::Scripts,
            ImportWarning::UnsupportedAuth,
            ImportWarning::UnsupportedBody,
            ImportWarning::UnsupportedItem,
        ]
    );

    let workspace = imported.item.into_workspace();
    let collection = &workspace.collections[0];
    assert_eq!(collection.name, "API da loja");
    assert_eq!(collection.requests.len(), 3);
    assert!(!collection.variables.contains_key("skip"));
    assert_eq!(collection.requests[0].folder, "Catalogo / Itens");
    assert_eq!(collection.requests[0].params, "a=1\na=2");

    let prepared = workspace.prepare(&collection.requests[0].id).unwrap();
    assert_eq!(prepared.method.as_str(), "PUT");
    assert_eq!(
        prepared.url.as_str(),
        "http://localhost:8080/items/42?a=1&a=2"
    );
    assert_eq!(prepared.body.unwrap(), b"{}");
    assert!(prepared.headers.iter().any(|(name, value)| {
        name.as_str() == "authorization" && value.as_bytes() == b"Bearer sintetico"
    }));

    let public = workspace.prepare(&collection.requests[1].id).unwrap();
    assert!(
        public
            .headers
            .iter()
            .all(|(name, _)| name.as_str() != "authorization")
    );
    let again = import_postman(COLLECTION).unwrap().item.into_workspace();
    assert_ne!(again.collections[0].id, collection.id);
    assert_ne!(
        again.collections[0].requests[0].id,
        collection.requests[0].id
    );
}

#[test]
fn parses_structured_url_api_key_and_form_encoding() {
    let import = import_postman(
        br#"{
      "item": [{
        "request": {
          "method": "POST",
          "url": {
            "protocol":"http", "host":["localhost"], "port":8080,
            "path":["itens"], "query":[{"key":"q","value":"a b"}]
          },
          "header":[
            {"key":"X-Note","value":"a\r\nX-Unwanted: b"}
          ],
          "body":{"mode":"urlencoded","urlencoded":[{"key":"q","value":"a b"}]},
          "auth":{"type":"apikey","apikey":{"key":"api_key","value":"synthetic","in":"query"}}
        }
      }, {
        "request": "http://localhost:8080"
      }]
    }"#,
    )
    .unwrap();
    assert!(
        import
            .warnings
            .contains(&ImportWarning::UnrepresentablePair)
    );
    let workspace = import.item.into_workspace();
    let first = workspace
        .prepare(&workspace.collections[0].requests[0].id)
        .unwrap();
    assert_eq!(
        first.url.as_str(),
        "http://localhost:8080/itens?q=a+b&api_key=synthetic"
    );
    assert_eq!(first.body.unwrap(), b"q=a+b");
    assert!(
        first
            .headers
            .iter()
            .all(|(name, _)| name.as_str() != "x-unwanted")
    );
    let second = workspace
        .prepare(&workspace.collections[0].requests[1].id)
        .unwrap();
    assert_eq!(second.method.as_str(), "GET");
}

#[test]
fn imports_bom_environment_and_rejects_invalid_exports() {
    let bytes = b"\xef\xbb\xbf{\"name\":\"Dev\",\"_postman_variable_scope\":\"environment\",\"values\":[{\"key\":\"port\",\"value\":8080},{\"key\":\"skip\",\"value\":false,\"disabled\":true}]}";
    let report = import_postman(bytes).unwrap();
    assert!(report.warnings.is_empty());
    assert!(matches!(&report.item, ImportedItem::Environment(_)));
    let workspace = report.item.into_workspace();
    assert_eq!(workspace.environments[0].id, workspace.active_environment);
    assert_eq!(workspace.environments[0].variables["port"], "8080");
    assert!(!workspace.environments[0].variables.contains_key("skip"));
    assert!(matches!(import_postman(b"{"), Err(ImportError::Json)));
    assert!(matches!(import_postman(b"[]"), Err(ImportError::Format)));
    assert!(matches!(import_postman(b"{}"), Err(ImportError::Format)));
}

#[test]
fn recognizes_legacy_collection_shape_without_schema_and_never_loads_referenced_files() {
    let import = import_postman(
        br#"{"item":[{"request":{
            "method":"POST",
            "url":"http://localhost:8080",
            "body":{"mode":"file","file":{"src":"/nonexistent/postman-body"}}
        }}]}"#,
    )
    .unwrap();
    assert_eq!(
        import.warnings.into_iter().collect::<Vec<_>>(),
        [ImportWarning::UnsupportedBody]
    );
    let workspace = import.item.into_workspace();
    let request = &workspace.collections[0].requests[0];
    assert!(workspace.prepare(&request.id).unwrap().body.is_none());
}

#[test]
fn writes_v2_without_replacing_an_existing_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("workspace.json");
    let workspace = import_postman(COLLECTION).unwrap().item.into_workspace();
    workspace.save_new(&output).unwrap();
    let initial = std::fs::read(&output).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&initial).unwrap()["version"],
        2
    );
    assert_eq!(
        Workspace::load(&output).unwrap().collections[0].name,
        "API da loja"
    );
    assert_eq!(
        workspace.save_new(&output).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(&output).unwrap(), initial);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&output).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
