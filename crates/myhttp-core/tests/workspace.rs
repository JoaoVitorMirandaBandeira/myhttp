use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::thread;

use myhttp_core::{
    AuthType, BodyType, Collection, Environment, PrepareError, PreparedField, PreparedUpload,
    Request, SaveError, Upload, UploadField, Workspace, WorkspaceError,
};
use serde_json::json;
use tempfile::tempdir;

const V1: &[u8] = include_bytes!("fixtures/workspace-v1.json");

#[test]
fn scripts_are_written_only_when_present_and_survive_reopening() {
    // Arquivo sem os campos de script abre e é gravado sem eles.
    let workspace = Workspace::from_json(V1).unwrap();
    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    workspace.save(&path).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("script_"), "{saved}");
    assert_eq!(Workspace::load(&path).unwrap(), workspace);

    let mut with_scripts = workspace.clone();
    let request = &mut with_scripts.collections[0].requests[0];
    request.script_before = "// antes".to_owned();
    request.script_after = "// depois".to_owned();
    with_scripts.save(&path).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("\"script_before\": \"// antes\""), "{saved}");
    assert!(saved.contains("\"script_after\": \"// depois\""), "{saved}");
    assert_eq!(Workspace::load(&path).unwrap(), with_scripts);
}

#[test]
fn prepares_legacy_request_using_environment_overrides() {
    let workspace = Workspace::from_json(V1).unwrap();
    assert_eq!(
        workspace.collections[0].requests[0].folder,
        "Catálogo / Itens"
    );
    let request = workspace.prepare("request").unwrap();
    assert_eq!(request.method, "PATCH");
    assert_eq!(
        request.url.as_str(),
        "http://localhost:8080/items?existing=%2B&tag=um+dois&tag=tr%C3%AAs"
    );
    assert_eq!(
        request
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
            .collect::<Vec<_>>(),
        [
            ("accept", "application/json"),
            ("authorization", "Bearer segredo-de-teste"),
            ("content-type", "application/json")
        ]
    );
    assert_eq!(request.body.unwrap(), r#"{"name":"João"}"#.as_bytes());
}

#[test]
fn rejects_unknown_workspace_versions_and_circular_variables() {
    assert!(matches!(
        Workspace::from_json(br#"{"version":3}"#),
        Err(WorkspaceError::Version(3))
    ));
    let mut workspace = Workspace::from_json(V1).unwrap();
    workspace.environments[0]
        .variables
        .insert("scheme".into(), "{{baseUrl}}".into());
    assert!(matches!(
        workspace.prepare("request"),
        Err(PrepareError::VariableCycle { .. })
    ));
    assert!(matches!(
        workspace.prepare("absent"),
        Err(PrepareError::RequestNotFound)
    ));
}

#[test]
fn rejects_invalid_headers_and_embedded_credentials() {
    let mut workspace = Workspace::from_json(V1).unwrap();
    workspace.environments[0]
        .variables
        .insert("token".into(), "x\r\nInjected: y".into());
    assert!(matches!(
        workspace.prepare("request"),
        Err(PrepareError::Header)
    ));
    workspace.collections[0].requests[0].url = "https://@example.invalid".into();
    assert!(matches!(
        workspace.prepare("request"),
        Err(PrepareError::Url)
    ));
}

#[test]
fn workspace_round_trip_creates_private_files_and_lock() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("myhttp/workspace.json");
    let lock_path = directory.path().join("myhttp/workspace.json.lock");
    let mut workspace = Workspace::from_json(V1).unwrap();

    workspace.save(&path).unwrap();
    assert_eq!(
        fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&lock_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["version"], 2);
    let entries: BTreeSet<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        BTreeSet::from([
            "workspace.json".to_string(),
            "workspace.json.lock".to_string()
        ])
    );
    assert_eq!(Workspace::load(&path).unwrap(), workspace);

    workspace.collections[0].name = "Atualizada".into();
    workspace.save(&path).unwrap();
    assert_eq!(Workspace::load(&path).unwrap(), workspace);
}

#[test]
fn round_trip_preserves_ids_folders_auth_bodies_and_drafts() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");

    let mut extra = BTreeMap::new();
    extra.insert(
        "drafts".into(),
        json!([
            {
                "id": "draft-1",
                "request_id": "req-bearer",
                "dirty": true,
                "request": {"method": "POST", "url": "https://example.invalid/draft"}
            }
        ]),
    );

    let workspace = Workspace {
        collections: vec![
            Collection {
                headers: String::new(),
                auth_type: AuthType::Inherit,
                auth_name: String::new(),
                auth_value: String::new(),
                extra: Default::default(),
                id: "col-1".into(),
                name: "Principal".into(),
                folders: Vec::new(),
                variables: BTreeMap::from([
                    ("host".into(), "https://col.invalid".into()),
                    ("shared".into(), "from-col".into()),
                ]),
                requests: vec![
                    Request {
                        disabled_inherited_headers: Vec::new(),
                        variables: Default::default(),
                        id: "req-none".into(),
                        name: "Ping".into(),
                        method: "GET".into(),
                        url: "{{host}}/ping".into(),
                        headers: String::new(),
                        params: String::new(),
                        body_type: BodyType::None,
                        body: String::new(),
                        upload: None,
                        graphql: None,
                        auth_type: AuthType::None,
                        auth_name: String::new(),
                        auth_value: String::new(),
                        script_before: String::new(),
                        script_after: String::new(),
                        folder: String::new(),
                        extra: Default::default(),
                    },
                    Request {
                        disabled_inherited_headers: Vec::new(),
                        variables: Default::default(),
                        id: "req-bearer".into(),
                        name: "Atualizar".into(),
                        method: "PUT".into(),
                        url: "{{host}}/items?a=1#frag".into(),
                        headers: "Accept: application/json\nAuthorization: stale".into(),
                        params: "b=2".into(),
                        body_type: BodyType::Json,
                        body: "{\"shared\":\"{{shared}}\"}".into(),
                        upload: None,
                        graphql: None,
                        auth_type: AuthType::Bearer,
                        auth_name: String::new(),
                        auth_value: "{{token}}".into(),
                        script_before: String::new(),
                        script_after: String::new(),
                        folder: "API / Itens".into(),
                        extra: Default::default(),
                    },
                    Request {
                        disabled_inherited_headers: Vec::new(),
                        variables: Default::default(),
                        id: "req-basic".into(),
                        name: "Form".into(),
                        method: "POST".into(),
                        url: "{{host}}/submit".into(),
                        headers: "content-type: custom".into(),
                        params: String::new(),
                        body_type: BodyType::Form,
                        body: "name=um dois\nempty=".into(),
                        upload: None,
                        graphql: None,
                        auth_type: AuthType::Basic,
                        auth_name: "user".into(),
                        auth_value: "pass".into(),
                        script_before: String::new(),
                        script_after: String::new(),
                        folder: "API / Auth".into(),
                        extra: Default::default(),
                    },
                    Request {
                        disabled_inherited_headers: Vec::new(),
                        variables: Default::default(),
                        id: "req-api-header".into(),
                        name: "Header Key".into(),
                        method: "POST".into(),
                        url: "{{host}}/text".into(),
                        headers: "x-api-key: old".into(),
                        params: String::new(),
                        body_type: BodyType::Text,
                        body: "olá {{shared}}".into(),
                        upload: None,
                        graphql: None,
                        auth_type: AuthType::ApiHeader,
                        auth_name: "X-API-Key".into(),
                        auth_value: "{{apiKey}}".into(),
                        script_before: String::new(),
                        script_after: String::new(),
                        folder: "API / Auth".into(),
                        extra: Default::default(),
                    },
                    Request {
                        disabled_inherited_headers: Vec::new(),
                        variables: Default::default(),
                        id: "req-api-query".into(),
                        name: "Query Key".into(),
                        method: "DELETE".into(),
                        url: "{{host}}/resource".into(),
                        headers: String::new(),
                        params: "force=true".into(),
                        body_type: BodyType::None,
                        body: String::new(),
                        upload: None,
                        graphql: None,
                        auth_type: AuthType::ApiQuery,
                        auth_name: "api_key".into(),
                        auth_value: "{{apiKey}}".into(),
                        script_before: String::new(),
                        script_after: String::new(),
                        folder: "API / Auth".into(),
                        extra: Default::default(),
                    },
                ],
            },
            Collection {
                headers: String::new(),
                auth_type: AuthType::Inherit,
                auth_name: String::new(),
                auth_value: String::new(),
                id: "col-2".into(),
                name: "Vazia".into(),
                folders: Vec::new(),
                variables: BTreeMap::new(),
                extra: Default::default(),
                requests: Vec::new(),
            },
        ],
        environments: vec![Environment {
            extra: Default::default(),
            id: "env-prod".into(),
            name: "Prod".into(),
            variables: BTreeMap::from([
                ("host".into(), "https://api.example.com".into()),
                ("token".into(), "tok-123".into()),
                ("apiKey".into(), "key-456".into()),
            ]),
        }],
        active_environment: "env-prod".into(),
        extra,
    };

    let request_ids = [
        "req-none",
        "req-bearer",
        "req-basic",
        "req-api-header",
        "req-api-query",
    ];
    let before: Vec<_> = request_ids
        .iter()
        .map(|id| workspace.prepare(id).unwrap())
        .collect();

    workspace.save(&path).unwrap();
    let reloaded = Workspace::load(&path).unwrap();
    assert_eq!(reloaded, workspace);
    assert_eq!(reloaded.extra.get("drafts"), workspace.extra.get("drafts"));

    let after: Vec<_> = request_ids
        .iter()
        .map(|id| reloaded.prepare(id).unwrap())
        .collect();
    assert_eq!(before, after);
}

#[test]
fn concurrent_saves_and_save_error_preserve_valid_workspace() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    let base = Workspace::from_json(V1).unwrap();
    base.save(&path).unwrap();

    thread::scope(|scope| {
        for index in 0..8 {
            let mut copy = base.clone();
            copy.collections[0].name = format!("Coleção {index}");
            let path = &path;
            scope.spawn(move || {
                copy.save(path).unwrap();
            });
        }
    });

    let loaded = Workspace::load(&path).unwrap();
    assert!(loaded.collections[0].name.starts_with("Coleção "));

    assert!(matches!(base.save(directory.path()), Err(SaveError::Io(_))));
    assert_eq!(Workspace::load(&path).unwrap(), loaded);
}

#[test]
fn matches_python_core_preparation_equivalence() {
    let form_workspace = Workspace {
        collections: vec![Collection {
            headers: String::new(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            id: "c1".into(),
            name: "Equivalence".into(),
            folders: Vec::new(),
            variables: BTreeMap::new(),
            extra: Default::default(),
            requests: vec![
                Request {
                    disabled_inherited_headers: Vec::new(),
                    variables: Default::default(),
                    id: "form-basic".into(),
                    name: "Form Basic".into(),
                    method: "POST".into(),
                    url: "https://example.com".into(),
                    headers: "content-type: custom".into(),
                    params: String::new(),
                    body_type: BodyType::Form,
                    body: "name=um dois\nempty=".into(),
                    upload: None,
                    graphql: None,
                    auth_type: AuthType::Basic,
                    auth_name: "user".into(),
                    auth_value: "pass".into(),
                    script_before: String::new(),
                    script_after: String::new(),
                    folder: String::new(),
                    extra: Default::default(),
                },
                Request {
                    disabled_inherited_headers: Vec::new(),
                    variables: Default::default(),
                    id: "api-key-empty".into(),
                    name: "Empty Key".into(),
                    method: "GET".into(),
                    url: "https://example.com".into(),
                    headers: String::new(),
                    params: String::new(),
                    body_type: BodyType::None,
                    body: String::new(),
                    upload: None,
                    graphql: None,
                    auth_type: AuthType::ApiQuery,
                    auth_name: String::new(),
                    auth_value: "secret".into(),
                    script_before: String::new(),
                    script_after: String::new(),
                    folder: String::new(),
                    extra: Default::default(),
                },
            ],
        }],
        environments: Vec::new(),
        active_environment: String::new(),
        extra: BTreeMap::new(),
    };

    let prepared = form_workspace.prepare("form-basic").unwrap();
    assert_eq!(
        prepared.body.as_deref(),
        Some(b"name=um+dois&empty=".as_slice())
    );
    assert_eq!(
        prepared
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
            .collect::<Vec<_>>(),
        [
            ("content-type", "custom"),
            ("authorization", "Basic dXNlcjpwYXNz")
        ]
    );
    assert!(matches!(
        form_workspace.prepare("api-key-empty"),
        Err(PrepareError::ApiKey)
    ));
}

#[test]
fn upload_round_trips_without_reading_disk_and_resolves_variables() {
    let directory = tempdir().unwrap();
    let workspace_path = directory.path().join("workspace.json");
    let disk_file = directory.path().join("segredo-disco.bin");
    fs::write(&disk_file, b"CONTEUDO-DISCO-NAO-EXPORTAR").unwrap();

    let workspace = Workspace {
        collections: vec![Collection {
            headers: String::new(),
            id: "col-1".into(),
            name: "Uploads".into(),
            folders: Vec::new(),
            variables: BTreeMap::from([
                ("campo".into(), "anexo".into()),
                ("mime".into(), "text/csv; charset=utf-8".into()),
            ]),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            extra: BTreeMap::new(),
            requests: vec![
                Request {
                    disabled_inherited_headers: Vec::new(),
                    id: "req-file".into(),
                    name: "Arquivo único".into(),
                    method: "PUT".into(),
                    url: "https://example.invalid/upload".into(),
                    headers: "Content-Type: application/octet-stream".into(),
                    params: String::new(),
                    body_type: BodyType::None,
                    body: String::new(),
                    upload: Some(Upload::File {
                        path: "{{pasta}}/{{arquivo}}".into(),
                    }),
                    graphql: None,
                    auth_type: AuthType::None,
                    auth_name: String::new(),
                    auth_value: String::new(),
                    script_before: String::new(),
                    script_after: String::new(),
                    folder: String::new(),
                    variables: BTreeMap::from([("arquivo".into(), "inexistente.bin".into())]),
                    extra: BTreeMap::new(),
                },
                Request {
                    disabled_inherited_headers: Vec::new(),
                    id: "req-multipart".into(),
                    name: "Multipart".into(),
                    method: "POST".into(),
                    url: "https://example.invalid/form".into(),
                    headers: String::new(),
                    params: String::new(),
                    body_type: BodyType::None,
                    body: String::new(),
                    upload: Some(Upload::Multipart {
                        fields: vec![
                            UploadField::Text {
                                name: "tag".into(),
                                value: "um".into(),
                            },
                            UploadField::Text {
                                name: "tag".into(),
                                value: "segredo-texto-{{sufixo}}".into(),
                            },
                            UploadField::File {
                                name: "{{campo}}".into(),
                                path: disk_file.to_string_lossy().into_owned(),
                                file_name: None,
                                content_type: None,
                            },
                            UploadField::File {
                                name: "{{campo}}".into(),
                                path: "{{pasta}}/vazio.csv".into(),
                                file_name: Some("relatorio-{{sufixo}}.csv".into()),
                                content_type: Some("{{mime}}".into()),
                            },
                        ],
                    }),
                    graphql: None,
                    auth_type: AuthType::None,
                    auth_name: String::new(),
                    auth_value: String::new(),
                    script_before: String::new(),
                    script_after: String::new(),
                    folder: String::new(),
                    variables: BTreeMap::from([("sufixo".into(), "final".into())]),
                    extra: BTreeMap::new(),
                },
            ],
        }],
        environments: vec![Environment {
            id: "env-1".into(),
            name: "Local".into(),
            variables: BTreeMap::from([(
                "pasta".into(),
                directory.path().to_string_lossy().into(),
            )]),
            extra: BTreeMap::new(),
        }],
        active_environment: "env-1".into(),
        extra: BTreeMap::new(),
    };

    // Exportação/gravação só guarda o caminho, sem ler o conteúdo do arquivo no disco.
    workspace.save(&workspace_path).unwrap();
    let saved_text = fs::read_to_string(&workspace_path).unwrap();
    assert!(saved_text.contains("segredo-disco.bin"));
    assert!(!saved_text.contains("CONTEUDO-DISCO-NAO-EXPORTAR"));

    let saved_json: serde_json::Value = serde_json::from_str(&saved_text).unwrap();
    assert_eq!(
        saved_json["collections"][0]["requests"][0]["body_type"],
        "Nenhum"
    );
    assert!(
        saved_json["collections"][0]["requests"][1]["upload"]["fields"][2]
            .get("file_name")
            .is_none()
    );

    let reloaded = Workspace::load(&workspace_path).unwrap();
    assert_eq!(reloaded, workspace);

    // `prepare` comum recusa upload; `prepare_upload` resolve variáveis sem abrir arquivos.
    assert!(matches!(
        reloaded.prepare("req-file"),
        Err(PrepareError::UploadRequiresStreaming)
    ));
    let (prepared_file, upload_file) = reloaded.prepare_upload("req-file").unwrap();
    assert!(prepared_file.body.is_none());
    assert_eq!(
        upload_file,
        Some(PreparedUpload::File(
            directory.path().join("inexistente.bin")
        ))
    );

    let (prepared_mp, upload_mp) = reloaded.prepare_upload("req-multipart").unwrap();
    assert!(prepared_mp.body.is_none());
    let expected = PreparedUpload::Multipart(vec![
        PreparedField::Text {
            name: "tag".into(),
            value: "um".into(),
        },
        PreparedField::Text {
            name: "tag".into(),
            value: "segredo-texto-final".into(),
        },
        PreparedField::File {
            name: "anexo".into(),
            path: disk_file,
            file_name: None,
            content_type: None,
        },
        PreparedField::File {
            name: "anexo".into(),
            path: directory.path().join("vazio.csv"),
            file_name: Some("relatorio-final.csv".into()),
            content_type: Some("text/csv; charset=utf-8".into()),
        },
    ]);
    assert_eq!(upload_mp, Some(expected.clone()));
    assert!(!format!("{reloaded:?}{expected:?}").contains("segredo-texto-final"));

    let inspection = reloaded.inspect("req-multipart").unwrap();
    assert!(inspection.variables.contains_key("campo"));
    assert!(inspection.variables.contains_key("mime"));
    assert!(inspection.variables.contains_key("pasta"));
    assert!(inspection.variables.contains_key("sufixo"));
}

#[test]
fn upload_rejects_unknown_fields_citing_the_key() {
    let mut doc: serde_json::Value = serde_json::from_slice(V1).unwrap();
    doc["collections"][0]["requests"][0]["upload"] = json!({
        "type": "file",
        "path": "arquivo.bin",
        "contentType": "text/plain"
    });
    let error = Workspace::from_json(&serde_json::to_vec(&doc).unwrap()).unwrap_err();
    assert!(
        matches!(error, WorkspaceError::UnknownUploadField(ref key) if key == "contentType"),
        "{error}"
    );
    assert!(error.to_string().contains("contentType"));

    doc["collections"][0]["requests"][0]["upload"] = json!({
        "type": "multipart",
        "fields": [{
            "type": "file",
            "name": "anexo",
            "path": "arquivo.bin",
            "contentType": "text/plain"
        }]
    });
    let error = Workspace::from_json(&serde_json::to_vec(&doc).unwrap()).unwrap_err();
    assert!(
        matches!(error, WorkspaceError::UnknownUploadField(ref key) if key == "contentType"),
        "{error}"
    );
    assert!(error.to_string().contains("contentType"));
}

#[test]
fn upload_validation_rejects_head_conflicts_and_missing_variables() {
    let mut workspace = Workspace {
        collections: vec![Collection {
            headers: String::new(),
            id: "c1".into(),
            name: "Uploads".into(),
            folders: Vec::new(),
            variables: BTreeMap::new(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            extra: BTreeMap::new(),
            requests: vec![Request {
                disabled_inherited_headers: Vec::new(),
                id: "r1".into(),
                name: "Teste".into(),
                method: "HEAD".into(),
                url: "https://example.invalid/upload".into(),
                headers: String::new(),
                params: String::new(),
                body_type: BodyType::None,
                body: String::new(),
                upload: Some(Upload::Multipart {
                    fields: vec![UploadField::File {
                        name: "f".into(),
                        path: "/tmp/a".into(),
                        file_name: Some("{{ausente}}".into()),
                        content_type: None,
                    }],
                }),
                graphql: None,
                auth_type: AuthType::None,
                auth_name: String::new(),
                auth_value: String::new(),
                script_before: String::new(),
                script_after: String::new(),
                folder: String::new(),
                variables: BTreeMap::new(),
                extra: BTreeMap::new(),
            }],
        }],
        environments: Vec::new(),
        active_environment: String::new(),
        extra: BTreeMap::new(),
    };

    assert!(matches!(
        workspace.prepare_upload("r1"),
        Err(PrepareError::Undefined { field, name }) if field == "upload, campo 1" && name == "ausente"
    ));

    workspace.collections[0].requests[0]
        .variables
        .insert("ausente".into(), "x.txt".into());
    assert!(matches!(
        workspace.prepare_upload("r1"),
        Err(PrepareError::HeadBody)
    ));
    assert!(
        workspace
            .inspect("r1")
            .unwrap()
            .variables
            .contains_key("ausente")
    );

    workspace.collections[0].requests[0].method = "POST".into();
    workspace.collections[0].requests[0].body_type = BodyType::Text;
    workspace.collections[0].requests[0].body = "texto".into();
    assert!(matches!(
        workspace.prepare_upload("r1"),
        Err(PrepareError::BodyAndUpload)
    ));
}
