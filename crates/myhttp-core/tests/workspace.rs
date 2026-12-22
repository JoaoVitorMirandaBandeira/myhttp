use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::thread;

use myhttp_core::{
    AuthType, BodyType, Collection, Environment, PrepareError, Request, SaveError, Workspace,
    WorkspaceError,
};
use serde_json::json;
use tempfile::tempdir;

const V1: &[u8] = include_bytes!("fixtures/workspace-v1.json");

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
                        variables: Default::default(),
                        id: "req-none".into(),
                        name: "Ping".into(),
                        method: "GET".into(),
                        url: "{{host}}/ping".into(),
                        headers: String::new(),
                        params: String::new(),
                        body_type: BodyType::None,
                        body: String::new(),
                        auth_type: AuthType::None,
                        auth_name: String::new(),
                        auth_value: String::new(),
                        folder: String::new(),
                        extra: Default::default(),
                    },
                    Request {
                        variables: Default::default(),
                        id: "req-bearer".into(),
                        name: "Atualizar".into(),
                        method: "PUT".into(),
                        url: "{{host}}/items?a=1#frag".into(),
                        headers: "Accept: application/json\nAuthorization: stale".into(),
                        params: "b=2".into(),
                        body_type: BodyType::Json,
                        body: "{\"shared\":\"{{shared}}\"}".into(),
                        auth_type: AuthType::Bearer,
                        auth_name: String::new(),
                        auth_value: "{{token}}".into(),
                        folder: "API / Itens".into(),
                        extra: Default::default(),
                    },
                    Request {
                        variables: Default::default(),
                        id: "req-basic".into(),
                        name: "Form".into(),
                        method: "POST".into(),
                        url: "{{host}}/submit".into(),
                        headers: "content-type: custom".into(),
                        params: String::new(),
                        body_type: BodyType::Form,
                        body: "name=um dois\nempty=".into(),
                        auth_type: AuthType::Basic,
                        auth_name: "user".into(),
                        auth_value: "pass".into(),
                        folder: "API / Auth".into(),
                        extra: Default::default(),
                    },
                    Request {
                        variables: Default::default(),
                        id: "req-api-header".into(),
                        name: "Header Key".into(),
                        method: "POST".into(),
                        url: "{{host}}/text".into(),
                        headers: "x-api-key: old".into(),
                        params: String::new(),
                        body_type: BodyType::Text,
                        body: "olá {{shared}}".into(),
                        auth_type: AuthType::ApiHeader,
                        auth_name: "X-API-Key".into(),
                        auth_value: "{{apiKey}}".into(),
                        folder: "API / Auth".into(),
                        extra: Default::default(),
                    },
                    Request {
                        variables: Default::default(),
                        id: "req-api-query".into(),
                        name: "Query Key".into(),
                        method: "DELETE".into(),
                        url: "{{host}}/resource".into(),
                        headers: String::new(),
                        params: "force=true".into(),
                        body_type: BodyType::None,
                        body: String::new(),
                        auth_type: AuthType::ApiQuery,
                        auth_name: "api_key".into(),
                        auth_value: "{{apiKey}}".into(),
                        folder: "API / Auth".into(),
                        extra: Default::default(),
                    },
                ],
            },
            Collection {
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
                    variables: Default::default(),
                    id: "form-basic".into(),
                    name: "Form Basic".into(),
                    method: "POST".into(),
                    url: "https://example.com".into(),
                    headers: "content-type: custom".into(),
                    params: String::new(),
                    body_type: BodyType::Form,
                    body: "name=um dois\nempty=".into(),
                    auth_type: AuthType::Basic,
                    auth_name: "user".into(),
                    auth_value: "pass".into(),
                    folder: String::new(),
                    extra: Default::default(),
                },
                Request {
                    variables: Default::default(),
                    id: "api-key-empty".into(),
                    name: "Empty Key".into(),
                    method: "GET".into(),
                    url: "https://example.com".into(),
                    headers: String::new(),
                    params: String::new(),
                    body_type: BodyType::None,
                    body: String::new(),
                    auth_type: AuthType::ApiQuery,
                    auth_name: String::new(),
                    auth_value: "secret".into(),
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
