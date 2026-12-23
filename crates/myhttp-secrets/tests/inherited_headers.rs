use myhttp_secrets::{SecretLocation, plan_workspace_migration, sanitize_workspace_for_export};
use serde_json::{Value, json};

/// Coleção e pasta com credenciais em cabeçalho, herdadas pela requisição `r`.
fn document() -> Value {
    json!({
        "version": 2,
        "collections": [{
            "id": "c", "name": "API", "variables": {},
            "headers": "X-Api-Key: sintetico-colecao-123456",
            "folders": [{
                "id": "f", "path": "A", "variables": {},
                "headers": "Authorization: Bearer sintetico-pasta-987654"
            }],
            "requests": [{
                "id": "r", "name": "Teste", "method": "GET", "url": "https://example.invalid/",
                "headers": "", "params": "", "body_type": "Nenhum", "body": "",
                "auth_type": "Nenhuma", "auth_name": "", "auth_value": "", "folder": "A",
                "variables": {}
            }]
        }]
    })
}

#[test]
fn inherited_credentials_are_offered_for_migration_with_their_origin() {
    let bytes = serde_json::to_vec(&document()).unwrap();
    let plan = plan_workspace_migration(&bytes, None).unwrap();
    let locations: Vec<&SecretLocation> = plan.candidates.iter().map(|c| &c.location).collect();
    assert!(
        locations
            .iter()
            .any(|location| matches!(location, SecretLocation::CollectionHeader { header, .. } if header == "X-Api-Key")),
        "{locations:?}"
    );
    assert!(
        locations
            .iter()
            .any(|location| matches!(location, SecretLocation::FolderHeader { header, .. } if header == "Authorization")),
        "{locations:?}"
    );
    let text = format!("{plan:?}");
    assert!(!text.contains("sintetico-colecao-123456"), "{text}");
    assert!(!text.contains("sintetico-pasta-987654"), "{text}");
}

#[test]
fn export_sanitizes_credentials_in_inherited_headers() {
    let export = sanitize_workspace_for_export(&document());
    let text = export.document.to_string();
    assert!(!text.contains("sintetico-colecao-123456"), "{text}");
    assert!(!text.contains("sintetico-pasta-987654"), "{text}");
    let collection = &export.document["collections"][0];
    assert!(collection["headers"].as_str().is_some());
    assert!(collection["folders"][0]["headers"].as_str().is_some());
}
