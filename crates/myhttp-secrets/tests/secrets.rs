use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;

use myhttp_secrets::{
    MapEnv, MemorySecretStore, Redactor, SecretError, SecretRef, SecretResolver, SecretStore,
    SecretValue, StoredIn, UnavailableStore, VaultStatus, apply_workspace_migration,
    plan_workspace_migration, sanitize_workspace_for_export,
};
use serde_json::json;

#[test]
fn reference_parsing_and_secret_value_redaction() {
    let keyring = SecretRef::parse("myhttp-secret://keyring/req:1:auth").unwrap();
    assert_eq!(keyring.to_string(), "myhttp-secret://keyring/req:1:auth");

    let env = SecretRef::parse("myhttp-secret://env/API_TOKEN_PROD").unwrap();
    assert_eq!(env.to_string(), "myhttp-secret://env/API_TOKEN_PROD");

    let session = SecretRef::parse("myhttp-secret://session/temp-1").unwrap();
    assert_eq!(session.to_string(), "myhttp-secret://session/temp-1");

    let serialized = serde_json::to_string(&keyring).unwrap();
    let roundtrip: SecretRef = serde_json::from_str(&serialized).unwrap();
    assert_eq!(roundtrip, keyring);

    assert!(SecretRef::parse("plaintext-token").is_err());
    assert!(SecretRef::parse("myhttp-secret://unknown/abc").is_err());
    assert!(SecretRef::parse("myhttp-secret://keyring/a/b").is_err());
    assert!(SecretRef::parse("myhttp-secret://env/1INVALID").is_err());

    let short = SecretValue::new("abc123");
    assert_eq!(short.masked(), "••••");
    assert!(!format!("{short:?}").contains("abc123"));

    let long = SecretValue::new("tok_live_secret_9876");
    assert_eq!(long.masked(), "••••9876");
    assert!(!format!("{long:?}").contains("tok_live_secret_9876"));
}

#[test]
fn redactor_and_export_sanitization_strip_plaintext_but_keep_references() {
    let secret = "sk_live_super_secret_token_999";
    let redactor = Redactor::new([secret.to_owned(), "short".to_owned()]);
    let cleaned = redactor.redact_text("Falha ao enviar com token sk_live_super_secret_token_999.");
    assert!(!cleaned.contains(secret));
    assert!(cleaned.contains("[REDACTED]"));

    let headers = vec![
        ("Authorization".to_owned(), format!("Bearer {secret}")),
        ("X-Api-Key".to_owned(), "chave-privada".to_owned()),
        ("X-Debug".to_owned(), format!("echo {secret}")),
        ("Accept".to_owned(), "application/json".to_owned()),
    ];
    let redacted_headers = redactor.redact_headers(&headers);
    assert_eq!(redacted_headers[0].1, "Bearer [REDACTED]");
    assert_eq!(redacted_headers[1].1, "[REDACTED]");
    assert_eq!(redacted_headers[2].1, "echo [REDACTED]");
    assert_eq!(redacted_headers[3].1, "application/json");

    let doc = json!({
        "version": 2,
        "drafts": {
            "draft-1": {"request": {
                "auth_type": "Nenhuma",
                "auth_value": "valor-desativado",
                "headers": [
                    {"key": "X-Api-Key", "value": "valor-do-rascunho"},
                    ["Authorization", "Bearer myhttp-secret://env/CI_SECRET"]
                ]
            }}
        },
        "environments": [
            {
                "id": "env-1",
                "name": "Local",
                "variables": {
                    "baseUrl": "https://api.exemplo.com",
                    "api_token": secret,
                    "ci_secret": "myhttp-secret://env/CI_SECRET"
                }
            }
        ],
        "collections": [
            {
                "id": "col-1",
                "name": "API",
                "variables": {
                    "client_secret": "segredo-colecao",
                    "prefix": "v1"
                },
                "requests": [
                    {
                        "id": "r1",
                        "name": "Com texto claro",
                        "auth_type": "Bearer",
                        "auth_value": "bearer-em-texto-claro",
                        "headers": "Authorization: Bearer valor-do-header\nAccept: application/json"
                    },
                    {
                        "id": "r2",
                        "name": "Com referência",
                        "auth_type": "Bearer",
                        "auth_value": "myhttp-secret://keyring/req:r2:auth"
                    }
                ]
            }
        ]
    });

    let sanitized = sanitize_workspace_for_export(&doc);
    assert_eq!(sanitized.stripped_count, 6);
    assert_eq!(sanitized.preserved_references, 3);

    let exported = serde_json::to_string(&sanitized.document).unwrap();
    assert!(!exported.contains(secret));
    assert!(!exported.contains("segredo-colecao"));
    assert!(!exported.contains("bearer-em-texto-claro"));
    assert!(!exported.contains("valor-do-header"));
    assert!(!exported.contains("valor-do-rascunho"));
    assert!(!exported.contains("valor-desativado"));
    assert!(exported.contains("Accept: application/json"));
    assert!(exported.contains("https://api.exemplo.com"));
    assert!(exported.contains("myhttp-secret://env/CI_SECRET"));
    assert!(exported.contains("myhttp-secret://keyring/req:r2:auth"));
}

#[test]
fn resolver_handles_keyring_env_and_unavailable_vault_with_session_fallback() {
    let mem = MemorySecretStore::new();
    mem.set("item-1", "Teste", &SecretValue::new("valor-do-cofre"))
        .unwrap();

    let mut env_map = BTreeMap::new();
    env_map.insert("CI_TOKEN".to_owned(), "valor-do-ci".to_owned());

    let resolver = SecretResolver::new(Box::new(mem), Box::new(MapEnv(env_map)));
    assert!(matches!(
        resolver.vault_status(),
        VaultStatus::Available { .. }
    ));

    assert_eq!(
        resolver
            .resolve(&SecretRef::keyring("item-1").unwrap())
            .unwrap()
            .expose(),
        "valor-do-cofre"
    );
    assert_eq!(
        resolver
            .resolve(&SecretRef::env("CI_TOKEN").unwrap())
            .unwrap()
            .expose(),
        "valor-do-ci"
    );
    assert!(matches!(
        resolver.resolve(&SecretRef::env("AUSENTE").unwrap()),
        Err(SecretError::EnvVarMissing(_))
    ));

    // Sessão com cofre indisponível expõe status acionável e aceita credencial temporária
    let unavailable = SecretResolver::new(
        Box::new(UnavailableStore::unavailable("D-Bus ausente")),
        Box::new(MapEnv::default()),
    );
    assert!(matches!(
        unavailable.vault_status(),
        VaultStatus::Unavailable { .. }
    ));

    let keyring_ref = SecretRef::keyring("item-1").unwrap();
    assert!(matches!(
        unavailable.resolve(&keyring_ref),
        Err(SecretError::VaultUnavailable { .. })
    ));

    unavailable.set_session_secret("item-1", SecretValue::new("temporario-na-sessao"));
    assert_eq!(
        unavailable.resolve(&keyring_ref).unwrap().expose(),
        "temporario-na-sessao"
    );

    let (stored_ref, stored_in) = unavailable
        .store_or_session("novo-id", "Novo", SecretValue::new("segredo-sessao"))
        .unwrap();
    assert_eq!(stored_in, StoredIn::Session);
    assert_eq!(stored_ref, SecretRef::session("novo-id").unwrap());
    assert_eq!(
        unavailable.resolve(&stored_ref).unwrap().expose(),
        "segredo-sessao"
    );
}

#[test]
fn reviewable_migration_plans_applies_selectively_and_preserves_on_vault_failure() {
    let dir = tempfile::tempdir().unwrap();
    let workspace_path = dir.path().join("workspace.json");
    let backup_path = dir.path().join("workspace.json.v1.bak");

    let initial_doc = json!({
        "version": 2,
        "active_environment": "dev",
        "environments": [
            {
                "id": "dev",
                "name": "Dev",
                "variables": {
                    "baseUrl": "http://localhost:8080",
                    "api_token": "tok_dev_super_secret_4321",
                    "ci_key": "myhttp-secret://env/CI_KEY"
                }
            }
        ],
        "collections": [
            {
                "id": "col-1",
                "name": "Principal",
                "variables": {},
                "requests": [
                    {
                        "id": "req-1",
                        "name": "Login",
                        "method": "POST",
                        "url": "{{baseUrl}}/login",
                        "headers": "",
                        "params": "",
                        "body_type": "Nenhum",
                        "body": "",
                        "auth_type": "Bearer",
                        "auth_name": "",
                        "auth_value": "bearer_plaintext_secret_8765",
                        "folder": ""
                    }
                ]
            }
        ]
    });
    let initial_bytes = serde_json::to_vec_pretty(&initial_doc).unwrap();
    std::fs::write(&workspace_path, &initial_bytes).unwrap();
    std::fs::write(&backup_path, b"{\"version\":1}").unwrap();

    // Plano somente leitura identifica candidatos, mascara prévias e detecta .v1.bak
    let plan = plan_workspace_migration(&initial_bytes, Some(&workspace_path)).unwrap();
    assert_eq!(plan.candidates.len(), 2);
    assert_eq!(plan.already_migrated, 1);
    assert_eq!(plan.backup_guidance.legacy_backups, vec![backup_path]);

    let plan_json = serde_json::to_string(&plan).unwrap();
    assert!(!plan_json.contains("tok_dev_super_secret_4321"));
    assert!(!plan_json.contains("bearer_plaintext_secret_8765"));

    // Falha no cofre nunca corrompe nem altera workspace.json
    let locked = UnavailableStore::locked();
    assert!(matches!(
        apply_workspace_migration(&workspace_path, None, &locked),
        Err(SecretError::VaultLocked { .. })
    ));
    assert_eq!(std::fs::read(&workspace_path).unwrap(), initial_bytes);

    // Aplicação seletiva: migra apenas `req:req-1:auth`
    let store = MemorySecretStore::new();
    let mut selected = BTreeSet::new();
    selected.insert("req:req-1:auth".to_owned());
    let outcome = apply_workspace_migration(&workspace_path, Some(&selected), &store).unwrap();
    assert_eq!(outcome.migrated_count, 1);
    assert_eq!(outcome.skipped_count, 1);

    // Permissão 0600 mantida
    let mode = std::fs::metadata(&workspace_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);

    // Segredo gravado no cofre e substituído por referência no JSON
    let updated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&workspace_path).unwrap()).unwrap();
    let reference = updated["collections"][0]["requests"][0]["auth_value"]
        .as_str()
        .unwrap();
    let SecretRef::Keyring { id } = SecretRef::parse(reference).unwrap() else {
        panic!("a migração deve usar o cofre");
    };
    assert_eq!(
        store.get(&id).unwrap().unwrap().expose(),
        "bearer_plaintext_secret_8765"
    );

    let copy = dir.path().join("copy.json");
    std::fs::write(&copy, &initial_bytes).unwrap();
    apply_workspace_migration(&copy, Some(&selected), &store).unwrap();
    let copied: serde_json::Value = serde_json::from_slice(&std::fs::read(copy).unwrap()).unwrap();
    assert_ne!(
        copied["collections"][0]["requests"][0]["auth_value"].as_str(),
        Some(reference)
    );
    // Item não selecionado foi preservado para decisão posterior
    assert_eq!(
        updated["environments"][0]["variables"]["api_token"],
        "tok_dev_super_secret_4321"
    );

    // Segunda execução migrando o restante é idempotente ao final
    let second = apply_workspace_migration(&workspace_path, None, &store).unwrap();
    assert_eq!(second.migrated_count, 1);
    assert_eq!(second.skipped_count, 0);

    let third = apply_workspace_migration(&workspace_path, None, &store).unwrap();
    assert_eq!(third.migrated_count, 0);
}

#[test]
fn migration_and_sanitization_cover_recognized_drafts_list_format() {
    let dir = tempfile::tempdir().unwrap();
    let workspace_path = dir.path().join("workspace.json");

    let doc = json!({
        "version": 2,
        "active_environment": "",
        "environments": [],
        "collections": [],
        "drafts": [
            {
                "id": "d1",
                "collection_id": "c1",
                "request": {
                    "id": "r1",
                    "name": "Req",
                    "method": "GET",
                    "url": "https://example.invalid",
                    "headers": "",
                    "params": "",
                    "body_type": "Nenhum",
                    "body": "",
                    "auth_type": "Bearer",
                    "auth_name": "",
                    "auth_value": "draft-secret-token-1234",
                    "folder": ""
                }
            },
            {"unknown": true}
        ]
    });
    let bytes = serde_json::to_vec_pretty(&doc).unwrap();
    std::fs::write(&workspace_path, &bytes).unwrap();

    // Antes da migração o token ainda está em claro: a redação precisa removê-lo.
    let sanitized = sanitize_workspace_for_export(&doc);
    let exported = serde_json::to_string(&sanitized.document).unwrap();
    assert!(!exported.contains("draft-secret-token-1234"));
    assert_eq!(sanitized.stripped_count, 1);

    let plan = plan_workspace_migration(&bytes, Some(&workspace_path)).unwrap();
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].id, "draft:d1:auth");

    let store = MemorySecretStore::new();
    let outcome = apply_workspace_migration(&workspace_path, None, &store).unwrap();
    assert_eq!(outcome.migrated_count, 1);

    let updated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&workspace_path).unwrap()).unwrap();
    let reference = updated["drafts"][0]["request"]["auth_value"]
        .as_str()
        .unwrap();
    assert!(reference.starts_with("myhttp-secret://keyring/"));
    assert_eq!(updated["drafts"][1]["unknown"], true);

    let sanitized = sanitize_workspace_for_export(&updated);
    let exported = serde_json::to_string(&sanitized.document).unwrap();
    assert!(!exported.contains("draft-secret-token-1234"));
    assert!(exported.contains("myhttp-secret://keyring/"));
}
