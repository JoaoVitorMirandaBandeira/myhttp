use myhttp_core::{PrepareError, Workspace, WorkspaceError};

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
        Err(PrepareError::VariableCycle(_))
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
