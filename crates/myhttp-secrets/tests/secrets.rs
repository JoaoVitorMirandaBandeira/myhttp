use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;

use myhttp_secrets::{
    MapEnv, MemorySecretStore, Redactor, SecretError, SecretRef, SecretResolver, SecretStore,
    SecretValue, StoredIn, UnavailableStore, VaultStatus, apply_workspace_migration,
    plan_workspace_migration, sanitize_workspace_for_export,
};
use serde_json::json;

#[test]
fn export_keeps_script_text_as_written() {
    let doc = json!({"collections": [{"id": "c", "requests": [{
        "id": "r", "url": "https://example.invalid/a", "folder": "",
        "script_before": "// antes\n// fetch('https://example.invalid/a')",
        "script_after": "// depois"
    }]}]});

    let sanitized = sanitize_workspace_for_export(&doc);
    let request = &sanitized.document["collections"][0]["requests"][0];
    assert_eq!(
        request["script_before"],
        "// antes\n// fetch('https://example.invalid/a')"
    );
    assert_eq!(request["script_after"], "// depois");
}

#[test]
fn delete_remove_do_cofre_e_da_sessao_ou_nao_remove_nada() {
    let store = MemorySecretStore::new();
    store.set("item", "item", &SecretValue::new("a")).unwrap();
    let resolver = SecretResolver::new(Box::new(store), Box::new(MapEnv::default()));
    let keyring = SecretRef::keyring("item").unwrap();
    let session = SecretRef::session("item").unwrap();
    resolver.set_session_secret("item", SecretValue::new("b"));
    resolver.delete(&keyring).unwrap();
    for reference in [&keyring, &session] {
        assert!(matches!(
            resolver.resolve(reference),
            Err(SecretError::NotFound(_))
        ));
    }
    assert!(resolver.delete(&SecretRef::env("TOKEN").unwrap()).is_err());

    // Bloqueado, o cofre pode guardar uma cópia: a da sessão também fica.
    let resolver = SecretResolver::new(
        Box::new(UnavailableStore::locked()),
        Box::new(MapEnv::default()),
    );
    resolver.set_session_secret("item", SecretValue::new("b"));
    for reference in [&keyring, &session] {
        assert!(matches!(
            resolver.delete(reference),
            Err(SecretError::VaultLocked { .. })
        ));
    }
    assert_eq!(resolver.resolve(&session).unwrap().expose(), "b");

    // Sem cofre nenhum, só o que está em memória pode ser apagado.
    let resolver = SecretResolver::new(
        Box::new(UnavailableStore::unavailable("sem cofre")),
        Box::new(MapEnv::default()),
    );
    resolver.set_session_secret("item", SecretValue::new("b"));
    assert!(matches!(
        resolver.delete(&keyring),
        Err(SecretError::VaultUnavailable { .. })
    ));
    resolver.delete(&session).unwrap();
    assert!(resolver.resolve(&session).is_err());
}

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
    let error = SecretRef::parse("myhttp-secret://sintetico-privado/abc").unwrap_err();
    assert!(!format!("{error}{error:?}").contains("sintetico-privado"));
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
fn a_redactor_with_more_secrets_keeps_the_previous_ones_and_the_longest_first() {
    let base = Redactor::new(["chave".to_owned()]);
    let both = base.with(["prefixo-chave".to_owned()]);
    assert_eq!(
        both.redact_text("prefixo-chave e chave"),
        "[REDACTED] e [REDACTED]"
    );
    assert_eq!(base.redact_text("prefixo-chave"), "prefixo-[REDACTED]");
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

/// Cofre que falha a partir da segunda gravação ou, se `edit` existir, altera esse arquivo.
#[derive(Default)]
struct FailingStore {
    inner: MemorySecretStore,
    ids: std::sync::Mutex<Vec<String>>,
    edit: Option<std::path::PathBuf>,
}

impl SecretStore for FailingStore {
    fn status(&self) -> VaultStatus {
        self.inner.status()
    }

    fn get(&self, id: &str) -> Result<Option<SecretValue>, SecretError> {
        self.inner.get(id)
    }

    fn set(&self, id: &str, label: &str, value: &SecretValue) -> Result<(), SecretError> {
        let mut ids = self.ids.lock().unwrap();
        match &self.edit {
            Some(path) => std::fs::write(path, b"{}").unwrap(),
            None if !ids.is_empty() => return Err(SecretError::Backend("falha".into())),
            None => {}
        }
        ids.push(id.to_owned());
        self.inner.set(id, label, value)
    }

    fn delete(&self, id: &str) -> Result<(), SecretError> {
        self.inner.delete(id)
    }
}

#[test]
fn failed_migration_removes_vault_items_and_leaves_no_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let bytes = serde_json::to_vec(&json!({
        "version": 2,
        "environments": [{"id": "e", "variables": {"token": "sintetico-um", "senha": "sintetico-dois"}}]
    }))
    .unwrap();

    for edit in [None, Some(path.clone())] {
        std::fs::write(&path, &bytes).unwrap();
        let store = FailingStore {
            edit: edit.clone(),
            ..FailingStore::default()
        };
        let error = apply_workspace_migration(&path, None, &store).unwrap_err();
        let expected = if edit.is_some() {
            assert!(matches!(error, SecretError::WorkspaceChanged));
            b"{}".to_vec()
        } else {
            assert!(matches!(error, SecretError::Backend(_)));
            bytes.clone()
        };
        assert_eq!(std::fs::read(&path).unwrap(), expected);
        let ids = store.ids.lock().unwrap();
        assert!(!ids.is_empty());
        assert!(ids.iter().all(|id| store.get(id).unwrap().is_none()));
        assert!(!dir.path().join("workspace.json.bak").exists());
    }
}

#[test]
fn numbered_backups_stay_listed_when_the_workspace_name_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let directory = tempfile::tempdir().unwrap();
    let path = directory
        .path()
        .canonicalize()
        .unwrap()
        .join(OsStr::from_bytes(b"workspace-\xff.json"));
    std::fs::write(&path, b"{}").unwrap();
    let second = path.with_file_name(OsStr::from_bytes(b"workspace-\xff.json.2.bak"));
    let third = path.with_file_name(OsStr::from_bytes(b"workspace-\xff.json.3.bak"));
    std::fs::write(&second, b"{}").unwrap();
    std::fs::write(&third, b"{}").unwrap();

    let plan = plan_workspace_migration(b"{}", Some(&path)).unwrap();
    assert_eq!(plan.backup_guidance.legacy_backups, [second, third]);
}

#[test]
fn masked_preview_leaves_out_control_characters() {
    let bytes = serde_json::to_vec(&json!({
        "environments": [{"id": "dev", "variables": {
            "token": "sintetico-token-abcd\u{1b}WX\tYZ"
        }}]
    }))
    .unwrap();
    let plan = plan_workspace_migration(&bytes, None).unwrap();
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].masked_preview, "••••WXYZ");
}

#[test]
fn migration_gives_repeated_ids_distinct_and_stable_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let workspace_path = dir.path().join("workspace.json");
    let request = |token: &str| json!({"id": "r1", "name": "Req", "auth_type": "Bearer", "auth_value": token});
    let draft = |token: &str| json!({"id": "d1", "request": request(token)});
    let environment = |token: &str| json!({"id": "e1", "variables": {"token": token}});
    let collection = |token: &str| json!({"id": "c1", "variables": {"token": format!("var-{token}")}, "requests": [request(token)]});
    let doc = json!({
        "version": 2,
        "collections": [collection("requisicao-um"), collection("requisicao-dois")],
        "drafts": [draft("rascunho-um"), draft("rascunho-dois")],
        "environments": [environment("ambiente-um"), environment("ambiente-dois")]
    });
    let bytes = serde_json::to_vec_pretty(&doc).unwrap();
    let slots = [
        ("col:c1:token", "/collections/0/variables/token"),
        ("req:r1:auth", "/collections/0/requests/0/auth_value"),
        ("col:c1:token-2", "/collections/1/variables/token"),
        ("req:r1:auth-2", "/collections/1/requests/0/auth_value"),
        ("draft:d1:auth", "/drafts/0/request/auth_value"),
        ("draft:d1:auth-2", "/drafts/1/request/auth_value"),
        ("env:e1:token", "/environments/0/variables/token"),
        ("env:e1:token-2", "/environments/1/variables/token"),
    ];

    let plan = plan_workspace_migration(&bytes, None).unwrap();
    let ids: Vec<_> = plan.candidates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, slots.map(|(id, _)| id));

    let store = MemorySecretStore::new();
    for (id, pointer) in slots {
        std::fs::write(&workspace_path, &bytes).unwrap();
        let selected = BTreeSet::from([id.to_owned()]);
        let outcome = apply_workspace_migration(&workspace_path, Some(&selected), &store).unwrap();
        assert_eq!(outcome.migrated_count, 1, "{id}");

        let updated: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&workspace_path).unwrap()).unwrap();
        for (other, other_pointer) in slots {
            let changed = updated.pointer(other_pointer) != doc.pointer(other_pointer);
            assert_eq!(changed, other_pointer == pointer, "{id} → {other}");
        }

        // Repetir a mesma aprovação não alcança o outro item de mesmo ID.
        let again = apply_workspace_migration(&workspace_path, Some(&selected), &store).unwrap();
        assert_eq!(again.migrated_count, 0, "{id}");
    }
}

#[test]
fn export_removes_sensitive_query_values_from_params_and_url() {
    let request = json!({
        "id": "r1",
        "auth_type": "API key na URL",
        "auth_name": "chave",
        "auth_value": "s-auth",
        "url": "{{baseUrl}}/a%20b?q=x+y&flag&api_key=s-url&api%5Fkey=s-cod&ch%61ve=s-chave&token={{token}}&secret=myhttp-secret://env/X&x-api-key=s-header&senha=#access_token=s-fragmento&aba=%20",
        "params": "q=a%20b\napi_key=s-params\n# chave=s-desativado\napi%5Fkey=s-params-cod\ntoken={{ token }}\nsecret=myhttp-secret://env/X\napi-key=s-hifen\nmisto_token=abc{{x}}\nsenha=\n"
    });
    let doc = json!({
        "version": 2,
        "collections": [{"id": "c1", "requests": [request]}],
        "drafts": [{"id": "d1", "request": request}]
    });

    let sanitized = sanitize_workspace_for_export(&doc);
    for pointer in ["/collections/0/requests/0", "/drafts/0/request"] {
        let exported = sanitized.document.pointer(pointer).unwrap();
        assert_eq!(
            exported["url"],
            "{{baseUrl}}/a%20b?q=x+y&flag&api_key=&api%5Fkey=&ch%61ve=&token={{token}}&secret=myhttp-secret://env/X&x-api-key=&senha=#access_token=&aba=%20"
        );
        assert_eq!(
            exported["params"],
            "q=a%20b\napi_key=\n# chave=\napi%5Fkey=\ntoken={{ token }}\nsecret=myhttp-secret://env/X\napi-key=\nmisto_token=\nsenha=\n"
        );
    }
    // Por requisição: 5 na URL, 5 em `params` e 1 em `auth_value`.
    assert_eq!(sanitized.stripped_count, 22);
    assert_eq!(sanitized.preserved_references, 4);
}

#[test]
fn export_removes_presigned_url_signature_parameters() {
    let names = [
        "X-Amz-Signature",
        "X-Amz-Security-Token",
        "X-Amz-Credential",
        "X-Goog-Signature",
        "X-Goog-Credential",
        "sig",
        "Signature",
    ];
    let pairs = |names: &[&str]| {
        names
            .iter()
            .enumerate()
            .map(|(index, name)| format!("{name}=sintetico-{index}"))
            .chain(["design=visivel".to_owned(), "page=2".to_owned()])
            .collect::<Vec<_>>()
    };
    let cleared = |names: &[&str]| {
        names
            .iter()
            .map(|name| format!("{name}="))
            .chain(["design=visivel".to_owned(), "page=2".to_owned()])
            .collect::<Vec<_>>()
    };
    let doc = json!({
        "collections": [{
            "id": "c",
            "requests": [{
                "id": "r1",
                "url": format!("https://example.invalid/p?{}", pairs(&names).join("&")),
                "params": pairs(&names).join("\n")
            }],
            "variables": {
                "baseUrl": format!("https://example.invalid/p?{}", pairs(&names).join("&"))
            }
        }]
    });

    let export = sanitize_workspace_for_export(&doc);
    let expected_url = format!("https://example.invalid/p?{}", cleared(&names).join("&"));
    let request = &export.document["collections"][0]["requests"][0];
    assert_eq!(request["url"], expected_url);
    assert_eq!(request["params"], cleared(&names).join("\n"));
    assert_eq!(
        export.document["collections"][0]["variables"]["baseUrl"],
        expected_url
    );
    assert_eq!(export.stripped_count, names.len() * 3);

    // A comparação não diferencia maiúsculas, mas exige o nome inteiro: `design` fica.
    let lowercase = ["x-amz-signature", "x-goog-credential", "signature"];
    let doc = json!({
        "url": format!("https://example.invalid/p?{}", pairs(&lowercase).join("&"))
    });
    let export = sanitize_workspace_for_export(&doc);
    assert_eq!(
        export.document["url"],
        format!(
            "https://example.invalid/p?{}",
            cleared(&lowercase).join("&")
        )
    );
    assert_eq!(export.stripped_count, lowercase.len());
}

#[test]
fn export_keeps_query_text_that_is_not_a_credential() {
    let urls = [
        "https://example.invalid/#/authors?page=2",
        "https://example.invalid/token?q=a?b&%é=1&chave=visivel#topo",
        "{{baseUrl}}/sem-query",
    ];
    for url in urls {
        // Sem "API key na URL", `auth_name` não torna o parâmetro sensível.
        let doc = json!({"auth_type": "Basic", "auth_name": "chave", "url": url});
        let sanitized = sanitize_workspace_for_export(&doc);
        assert_eq!(sanitized.document["url"], url);
        assert_eq!(sanitized.stripped_count, 0);
    }

    let doc = json!({"url": "https://example.invalid/?api_key=s-um#/rota?token=s-dois"});
    let sanitized = sanitize_workspace_for_export(&doc);
    assert_eq!(
        sanitized.document["url"],
        "https://example.invalid/?api_key=#/rota?token="
    );

    // Fora do fragmento, `?` faz parte do nome e não descarta o que vem antes dele.
    let doc = json!({
        "params": "token?=s-um",
        "url": "https://example.invalid/?api_key?v2=s-dois#access_token=s-tres?y=1"
    });
    let sanitized = sanitize_workspace_for_export(&doc);
    assert_eq!(sanitized.document["params"], "token?=");
    assert_eq!(
        sanitized.document["url"],
        "https://example.invalid/?api_key?v2=#access_token="
    );
}

#[test]
fn export_removes_percent_encoded_braces_from_sensitive_query_values() {
    let doc = json!({
        "url": "https://example.invalid/?api_key=%7B%7Bsegredo%7D%7D&token={{token}}",
        "params": "api_key=%7B%7Bsegredo%7D%7D\ntoken={{token}}"
    });

    let sanitized = sanitize_workspace_for_export(&doc);
    assert_eq!(
        sanitized.document["url"],
        "https://example.invalid/?api_key=&token={{token}}"
    );
    assert_eq!(sanitized.document["params"], "api_key=\ntoken={{token}}");
    assert_eq!(sanitized.stripped_count, 2);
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

#[test]
fn migration_and_export_cover_folder_paths_local_variables_and_drafts() {
    let doc = json!({
        "version": 2,
        "collections": [{
            "id":"c", "name":"API", "auth_type":"Basic", "auth_name":"user",
            "auth_value":"sintetico-colecao",
            "folders":[
                {"id":"f", "path":"A", "auth_type":"Bearer","auth_value":"sintetico-raiz",
                 "variables":{"api_token":"sintetico-var-raiz"}},
                {"id":"f", "path":"A / B", "auth_type":"API key na URL", "auth_name":"key",
                 "auth_value":"sintetico-filha", "variables":{"api_token":"sintetico-var-filha"}},
                {"id":"f", "path":"C", "auth_type":"API key no header","auth_name":"X-Custom",
                 "auth_value":"{{api_token}}"}
            ],
            "requests":[{"id":"r", "auth_type":"Herdar",
                "variables":{"token/privado~1":"sintetico-local", "base":"publico"}}]
        }],
        "drafts":[{"id":"d", "request":{"id":"r", "auth_type":"Nenhuma",
            "variables":{"senha":"sintetico-rascunho", "token":"myhttp-secret://env/TEST_TOKEN"}}}]
    });
    let export = sanitize_workspace_for_export(&doc);
    assert!(!export.document.to_string().contains("sintetico-"));
    assert_eq!(export.preserved_references, 1);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let bytes = serde_json::to_vec(&doc).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let plan = plan_workspace_migration(&bytes, None).unwrap();
    assert_eq!(plan.candidates.len(), 7);
    assert_eq!(plan.already_migrated, 1);
    assert!(!format!("{plan:?}").contains("sintetico-"));
    let selected = plan
        .candidates
        .iter()
        .filter(|c| {
            matches!(&c.location,
                myhttp_secrets::SecretLocation::FolderVariable { path, .. } if path == "A / B"
            )
        })
        .map(|c| c.id.clone())
        .collect();
    let store = MemorySecretStore::new();
    let partial = apply_workspace_migration(&path, Some(&selected), &store).unwrap();
    assert_eq!(partial.migrated_count, 1);
    let read =
        || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();
    let partial = read();
    assert_eq!(
        partial["collections"][0]["folders"][0]["variables"]["api_token"],
        "sintetico-var-raiz"
    );

    let outcome = apply_workspace_migration(&path, None, &store).unwrap();
    assert_eq!(outcome.migrated_count, 6);
    let migrated = read();
    assert!(!migrated.to_string().contains("sintetico-"));
    assert_eq!(
        migrated["collections"][0]["folders"][2]["auth_value"],
        "{{api_token}}"
    );
    assert_eq!(
        migrated["collections"][0]["requests"][0]["variables"]["base"],
        "publico"
    );
    for slot in [
        "/collections/0/auth_value",
        "/collections/0/folders/0/auth_value",
        "/collections/0/folders/0/variables/api_token",
        "/collections/0/folders/1/auth_value",
        "/collections/0/folders/1/variables/api_token",
        "/collections/0/requests/0/variables/token~1privado~01",
        "/drafts/0/request/variables/senha",
    ] {
        let raw = migrated.pointer(slot).unwrap().as_str().unwrap();
        let SecretRef::Keyring { id } = SecretRef::parse(raw).unwrap() else {
            panic!("referência fora do cofre");
        };
        assert_eq!(
            store.get(&id).unwrap().unwrap().expose(),
            doc.pointer(slot).unwrap().as_str().unwrap()
        );
        assert_eq!(export.document.pointer(slot).unwrap(), "");
    }
    assert_eq!(
        sanitize_workspace_for_export(&migrated).preserved_references,
        8
    );
    assert_eq!(
        apply_workspace_migration(&path, None, &store)
            .unwrap()
            .migrated_count,
        0
    );
}

#[test]
fn migration_moves_sensitive_headers_one_by_one_and_preserves_the_text() {
    let headers = "Authorization: Bearer sintetico-autorizacao\r\nAccept: application/json\r\n# Cookie:  sintetico-desativado \r\nCookie: sintetico-cookie\r\nx-custom: sintetico-pasta\r\nX-Api-Key: {{prefixo}}-{{token}}\r\nProxy-Authorization: Bearer myhttp-secret://env/X\r\nApi-Key:\r\n";
    let doc = json!({
        "version": 2,
        "collections": [{
            "id": "c",
            "folders": [{"id": "f", "path": "A", "auth_type": "API key no header", "auth_name": "X-Custom"}],
            "requests": [{"id": "r", "folder": "A", "headers": headers}]
        }],
        "drafts": [{"id": "d", "collection_id": "c",
            "request": {"id": "r", "headers": "X-CUSTOM: sintetico-rascunho"}}]
    });
    let bytes = serde_json::to_vec(&doc).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    std::fs::write(&path, &bytes).unwrap();

    let plan = plan_workspace_migration(&bytes, None).unwrap();
    let ids: Vec<_> = plan.candidates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "req:r:header:Authorization",
            "req:r:header:Cookie",
            "req:r:header:Cookie-2",
            "req:r:header:x-custom",
            "draft:d:header:X-CUSTOM",
        ]
    );
    assert_eq!(plan.already_migrated, 1);
    assert!(plan.candidates.iter().all(|c| c.masked_preview == "••••"));
    assert!(!format!("{plan:?}").contains("sintetico-"));
    assert!(!serde_json::to_string(&plan).unwrap().contains("sintetico-"));

    let store = MemorySecretStore::new();
    let read =
        || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();
    let stored = |reference: &str| {
        let SecretRef::Keyring { id } = SecretRef::parse(reference).unwrap() else {
            panic!("referência fora do cofre");
        };
        store.get(&id).unwrap().unwrap().expose().to_owned()
    };
    let slot = "/collections/0/requests/0/headers";

    // Aprovar um de dois cabeçalhos de mesmo nome altera só o valor dele.
    let selected = BTreeSet::from(["req:r:header:Cookie-2".to_owned()]);
    let outcome = apply_workspace_migration(&path, Some(&selected), &store).unwrap();
    assert_eq!((outcome.migrated_count, outcome.skipped_count), (1, 4));
    let partial = read();
    let text = partial.pointer(slot).unwrap().as_str().unwrap();
    let reference = text
        .split('\n')
        .nth(3)
        .and_then(|line| line.strip_prefix("Cookie: "))
        .and_then(|value| value.strip_suffix('\r'))
        .unwrap();
    assert_eq!(stored(reference), "sintetico-cookie");
    assert_eq!(text, headers.replace("sintetico-cookie", reference));

    let outcome = apply_workspace_migration(&path, None, &store).unwrap();
    assert_eq!(outcome.migrated_count, 4);
    let migrated = read();
    assert!(!migrated.to_string().contains("sintetico-"));
    let lines: Vec<&str> = migrated
        .pointer(slot)
        .unwrap()
        .as_str()
        .unwrap()
        .split('\n')
        .collect();
    let original: Vec<&str> = headers.split('\n').collect();
    assert_eq!(lines.len(), original.len());
    for index in [1, 5, 6, 7, 8] {
        assert_eq!(lines[index], original[index]);
    }
    for (index, prefix, suffix, secret) in [
        (0, "Authorization: ", "\r", "Bearer sintetico-autorizacao"),
        (2, "# Cookie:  ", " \r", "sintetico-desativado"),
        (4, "x-custom: ", "\r", "sintetico-pasta"),
    ] {
        let reference = lines[index]
            .strip_prefix(prefix)
            .and_then(|value| value.strip_suffix(suffix))
            .unwrap();
        assert_eq!(stored(reference), secret);
    }
    let draft = migrated["drafts"][0]["request"]["headers"]
        .as_str()
        .unwrap();
    assert_eq!(
        stored(draft.strip_prefix("X-CUSTOM: ").unwrap()),
        "sintetico-rascunho"
    );
    assert_eq!(
        sanitize_workspace_for_export(&migrated).preserved_references,
        6
    );

    let again = apply_workspace_migration(&path, None, &store).unwrap();
    assert_eq!(again.migrated_count, 0);
}

#[test]
fn migration_skips_values_built_from_variables_or_embedding_references() {
    let doc = json!({
        "version": 2,
        "environments": [{"id": "e", "variables": {
            "token": "{{prefixo}}-{{token}}",
            "api_token": "abc{{x}}",
            "senha": "{{{x}}}",
            "password": "{{ a }}",
            "client_secret": "Bearer myhttp-secret://env/X",
            "secret": "literal-{{}}"
        }}],
        "collections": [{"id": "c", "auth_type": "Bearer", "auth_value": "{{ a }}:{{ b }}",
            "requests": [{"id": "r", "headers": "Authorization: Bearer {{token}}"}]}]
    });
    let bytes = serde_json::to_vec(&doc).unwrap();
    let plan = plan_workspace_migration(&bytes, None).unwrap();
    let ids: Vec<_> = plan.candidates.iter().map(|c| c.id.as_str()).collect();
    // `{{}}` não é variável para o envio, então o valor é texto literal.
    assert_eq!(ids, ["env:e:secret"]);
}

#[test]
fn export_preserves_auth_values_made_only_of_variables() {
    let doc = json!({
        "version": 2,
        "collections": [{
            "id": "c",
            "auth_type": "Bearer",
            "auth_value": "{{token}}",
            "folders": [
                {"path": "A", "auth_value": "{{token}}"},
                {"path": "B", "auth_value": "Bearer {{remoto}}"},
                {"path": "C", "auth_value": "basic {{ publico }}"},
                {"path": "D", "auth_value": "{{ a }} {{ b }}"},
                {"path": "E", "auth_value": "Bearer sintetico-literal"},
                {"path": "F", "auth_value": "sintetico-{{token}}"},
                {"path": "G", "auth_value": "{{token}}-sintetico"},
                {"path": "H", "auth_value": "Bearer sintetico-{{token}}"},
                {"path": "I", "auth_value": "{{token}}:{{remoto}}"}
            ],
            "requests": [
                {"id": "r1", "auth_value": "{{token}}"},
                {"id": "r2", "auth_value": "sintetico-literal"},
                {"id": "r3", "auth_value": "myhttp-secret://env/CI_TOKEN"}
            ]
        }],
        "drafts": [{"id": "d", "request": {"auth_value": "Basic {{publico}}"}}],
        "environments": [{
            "id": "e",
            "variables": {
                "token": "sintetico-token",
                "publico": "valor-publico",
                "remoto": "myhttp-secret://env/CI_TOKEN"
            }
        }]
    });

    let export = sanitize_workspace_for_export(&doc);
    let collection = &export.document["collections"][0];
    assert_eq!(collection["auth_value"], "{{token}}");
    let folders = collection["folders"].as_array().unwrap();
    assert_eq!(folders[0]["auth_value"], "{{token}}");
    assert_eq!(folders[1]["auth_value"], "Bearer {{remoto}}");
    assert_eq!(folders[2]["auth_value"], "basic {{ publico }}");
    assert_eq!(folders[3]["auth_value"], "{{ a }} {{ b }}");
    for folder in &folders[4..] {
        assert_eq!(folder["auth_value"], "");
    }
    let requests = collection["requests"].as_array().unwrap();
    assert_eq!(requests[0]["auth_value"], "{{token}}");
    assert_eq!(requests[1]["auth_value"], "");
    assert_eq!(requests[2]["auth_value"], "myhttp-secret://env/CI_TOKEN");
    assert_eq!(
        export.document["drafts"][0]["request"]["auth_value"],
        "Basic {{publico}}"
    );
    let variables = &export.document["environments"][0]["variables"];
    assert_eq!(variables["token"], "");
    assert_eq!(variables["publico"], "valor-publico");
    assert_eq!(variables["remoto"], "myhttp-secret://env/CI_TOKEN");

    let exported = serde_json::to_string(&export.document).unwrap();
    assert!(!exported.contains("sintetico-"));
    assert_eq!(export.stripped_count, 7);
    assert_eq!(export.preserved_references, 2);
}

#[test]
fn export_applies_inherited_query_api_key_rules() {
    let request = json!({
        "id": "r",
        "folder": "A",
        "auth_type": "Herdar",
        "url": "https://example.invalid/?k1=sintetico-um&k2=sintetico-dois&q=visivel",
        "params": "K1=sintetico-tres\nk2={{valor}}\nq=visivel"
    });
    let doc = json!({
        "collections": [
            {"id": "c", "auth_type": "API key na URL", "auth_name": "k1",
             "folders": [{"path": "A", "auth_type": "API key na URL", "auth_name": " k2 "}],
             "requests": [request]},
            {"id": "outra", "requests": [request]}
        ],
        "drafts": [
            {"id": "d1", "collection_id": "c", "request": request},
            {"id": "d2", "collection_id": "ausente", "request": request},
            {"id": "d3", "collection_id": "outra", "request": request}
        ]
    });

    let export = sanitize_workspace_for_export(&doc);
    for pointer in [
        "/collections/0/requests/0",
        "/drafts/0/request",
        "/drafts/1/request",
    ] {
        let exported = export.document.pointer(pointer).unwrap();
        assert_eq!(
            exported["url"],
            "https://example.invalid/?k1=&k2=&q=visivel"
        );
        assert_eq!(exported["params"], "K1=\nk2={{valor}}\nq=visivel");
    }
    for pointer in ["/collections/1/requests/0", "/drafts/2/request"] {
        assert_eq!(export.document.pointer(pointer), Some(&request));
    }
    assert_eq!(export.stripped_count, 9);
}

#[test]
fn export_removes_credentials_embedded_in_urls() {
    let removed = [
        (
            "https://usuario:sintetico@example.invalid/a?b=1",
            "https://example.invalid/a?b=1",
        ),
        (
            "https://sintetico-token@example.invalid",
            "https://example.invalid",
        ),
        (
            "https://sintetico-token:@example.invalid",
            "https://example.invalid",
        ),
        (
            "https://u:sintetico@parte@example.invalid:8443/x#f",
            "https://example.invalid:8443/x#f",
        ),
        (
            "{{esquema}}://u:sintetico@{{host}}/p",
            "{{esquema}}://{{host}}/p",
        ),
    ];
    for (url, expected) in removed {
        let doc = json!({
            "url": url,
            "environments": [{"variables": {"baseUrl": url}}]
        });
        let export = sanitize_workspace_for_export(&doc);
        assert_eq!(export.document["url"], expected);
        assert_eq!(
            export.document["environments"][0]["variables"]["baseUrl"],
            expected
        );
        assert_eq!(export.stripped_count, 2);
    }

    for url in [
        "https://{{usuario}}:{{senha}}@example.invalid",
        "https://admin:{{senha}}@example.invalid",
        "https://{{token}}@example.invalid",
        "https://example.invalid/@me",
        "https://example.invalid?email=a@b",
        "https://example.invalid#a@b",
        "https://example.invalid/?next=https://u:p@h",
        "{{base}}/p?next=https://u:p@h",
        "contato@example.invalid",
    ] {
        let doc = json!({"url": url});
        let export = sanitize_workspace_for_export(&doc);
        assert_eq!(export.document["url"], url);
        assert_eq!(export.stripped_count, 0);
    }
}

#[test]
fn export_keeps_graphql_query_and_variables_as_written() {
    // Consulta e variáveis não são campos de formulário: saem como estão, referências inclusive.
    let graphql = json!({
        "query": "query($id: ID) { item(id: $id) { nome } }",
        "variables": "{\"id\": \"{{id}}\", \"token\": \"myhttp-secret://env/X\"}"
    });
    let request = json!({"body_type": "Nenhum", "body": "", "graphql": graphql});
    let doc = json!({
        "collections": [{"requests": [request.clone()]}],
        "drafts": [{"request": request}]
    });

    let export = sanitize_workspace_for_export(&doc);
    for pointer in ["/collections/0/requests/0", "/drafts/0/request"] {
        assert_eq!(
            export.document.pointer(pointer).unwrap()["graphql"],
            graphql
        );
    }
}

#[test]
fn export_cleans_sensitive_form_fields_only_in_form_bodies() {
    let body = "nome=visivel\nsenha=sintetico-um\n# api_key=sintetico-dois\ntoken={{token}}\nsecret=myhttp-secret://env/X";
    let request = |body_type: &str| json!({"body_type": body_type, "body": body});
    let doc = json!({
        "collections": [{"requests": [request("Formulário"), request("JSON"), request("Texto")]}],
        "drafts": [{"request": request("Formulário")}]
    });

    let export = sanitize_workspace_for_export(&doc);
    for pointer in ["/collections/0/requests/0", "/drafts/0/request"] {
        assert_eq!(
            export.document.pointer(pointer).unwrap()["body"],
            "nome=visivel\nsenha=\n# api_key=\ntoken={{token}}\nsecret=myhttp-secret://env/X"
        );
    }
    let requests = &export.document["collections"][0]["requests"];
    assert_eq!(requests[1]["body"], body);
    assert_eq!(requests[2]["body"], body);
    assert_eq!(export.stripped_count, 4);
    assert_eq!(export.preserved_references, 2);
}

#[test]
fn export_removes_headers_with_sensitive_names_outside_the_fixed_list() {
    let common = "Content-Type: application/json\n# Accept: text/plain\nUser-Agent: myhttp";
    let doc = json!({"headers": format!(
        "{common}\nX-Api-Token: sintetico-um\n# X-Goog-Api-Key: sintetico-dois\nX-Access-Key: sintetico-tres"
    )});

    let export = sanitize_workspace_for_export(&doc);
    assert_eq!(export.document["headers"], common);
    assert_eq!(export.stripped_count, 3);
}

#[test]
fn folder_api_key_rules_reach_only_descendant_requests() {
    let url = "https://example.invalid/?id=123&outro=456";
    let headers = "X-Custom: um\nX-Outro: dois";
    let request = |id: &str, folder: &str| json!({"id": id, "folder": folder, "url": url, "headers": headers});
    let rule = |path: &str, kind: &str, name: &str| json!({"path": path, "auth_type": kind, "auth_name": name});
    let doc = json!({
        "collections": [{
            "id": "c",
            "folders": [
                rule("A", "API key na URL", "id"),
                rule("A / B", "API key na URL", "outro"),
                rule("H", "API key no header", "X-Custom"),
                rule("H / B", "API key no header", "X-Outro")
            ],
            "requests": [
                request("url", "A / B"),
                request("header", "H / B / Implícita"),
                request("prefixo-url", "AB"),
                request("prefixo-header", "HB")
            ]
        }],
        "drafts": [{"id": "d", "collection_id": "c", "request": request("r", "AB")}]
    });

    let export = sanitize_workspace_for_export(&doc);
    let requests = &export.document["collections"][0]["requests"];
    assert_eq!(requests[0]["url"], "https://example.invalid/?id=&outro=");
    assert_eq!(requests[0]["headers"], headers);
    assert_eq!(requests[1]["url"], url);
    assert_eq!(requests[1]["headers"], "");
    for index in [2, 3] {
        assert_eq!(requests[index], doc["collections"][0]["requests"][index]);
    }
    // Rascunhos continuam conservadores.
    let draft = &export.document["drafts"][0]["request"];
    assert_eq!(draft["url"], "https://example.invalid/?id=&outro=");
    assert_eq!(draft["headers"], "");
    assert_eq!(export.stripped_count, 8);

    let bytes = serde_json::to_vec(&doc).unwrap();
    let plan = plan_workspace_migration(&bytes, None).unwrap();
    let ids: Vec<_> = plan.candidates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "req:header:header:X-Custom",
            "req:header:header:X-Outro",
            "draft:d:header:X-Custom",
            "draft:d:header:X-Outro",
        ]
    );
}

#[test]
fn export_redacts_inherited_api_headers_in_requests_and_drafts() {
    let doc = json!({
        "collections": [{
            "id":"c", "auth_type":"API key no header", "auth_name":"X-Collection",
            "folders":[{"path":"A", "auth_type":"API key no header", "auth_name":"X-Custom"}],
            "requests":[
                {"folder":"A / Implícita", "auth_type":"Herdar",
                 "headers":"x-CUSTOM: sintetico-pasta\nAccept: application/json"},
                {"auth_type":"Herdar", "headers":{"X-Collection":"sintetico-colecao", "Accept":"text/plain"}},
                {"folder":"A", "auth_type":"Nenhuma", "headers":"# X-Custom: sintetico-inativo"},
                {"auth_type":"API key no header", "auth_name":"X-Local", "headers":"X-Local: sintetico-local"}
            ]
        }, {
            "id":"outra", "requests":[{"headers":"X-Custom: publico"}]
        }],
        "drafts":[
            {"id":"d", "collection_id":"c", "request":{"folder":"A", "auth_type":"Herdar", "headers":[
                ["X-Custom", "sintetico-par"],
                {"key":"x-collection", "value":"sintetico-objeto"},
                {"name":"X-Custom", "value":"myhttp-secret://env/TEST_TOKEN"}
            ]}},
            {"id":"d2", "collection_id":"ausente", "request":{"auth_type":"Herdar",
                "headers":{"X-Custom":"sintetico-orfao"}}},
            {"id":"d3", "collection_id":"outra", "request":{"headers":"X-Custom: publico"}}
        ]
    });
    let export = sanitize_workspace_for_export(&doc);
    assert!(!export.document.to_string().contains("sintetico-"));
    assert_eq!(
        export.document["drafts"][2]["request"]["headers"],
        "X-Custom: publico"
    );
    assert_eq!(export.stripped_count, 7);
    assert_eq!(export.preserved_references, 1);
    let requests = &export.document["collections"][0]["requests"];
    assert_eq!(requests[0]["headers"], "Accept: application/json");
    assert_eq!(requests[1]["headers"]["Accept"], "text/plain");
    assert_eq!(
        export.document["collections"][1]["requests"][0]["headers"],
        "X-Custom: publico"
    );
}

#[test]
fn export_keeps_upload_paths_without_disk_content_like_common_form() {
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("arquivo.bin");
    std::fs::write(&file_path, b"CONTEUDO-DISCO-NAO-EXPORTAR").unwrap();

    let doc = json!({
        "version": 2,
        "collections": [{
            "id": "c1",
            "name": "API",
            "requests": [{
                "id": "r1",
                "name": "Upload",
                "method": "POST",
                "url": "https://example.invalid/upload",
                "headers": "Authorization: Bearer segredo-header",
                "params": "token=segredo-param",
                "body_type": "Nenhum",
                "body": "",
                "upload": {
                    "type": "multipart",
                    "fields": [
                        {"type": "text", "name": "password", "value": "valor-do-campo"},
                        {"type": "file", "name": "anexo", "path": file_path.to_string_lossy()}
                    ]
                },
                "auth_type": "Bearer",
                "auth_name": "",
                "auth_value": "segredo-auth",
                "folder": ""
            }]
        }]
    });

    let sanitized = sanitize_workspace_for_export(&doc);
    let req = &sanitized.document["collections"][0]["requests"][0];
    assert_eq!(req["auth_value"], "");
    assert_eq!(req["headers"], "");
    assert_eq!(req["params"], "token=");
    // Como em `Formulário`, o valor do campo sensível sai vazio e os caminhos ficam, sem ler o disco.
    assert_eq!(
        req["upload"],
        json!({
            "type": "multipart",
            "fields": [
                {"type": "text", "name": "password", "value": ""},
                {"type": "file", "name": "anexo", "path": file_path.to_string_lossy()}
            ]
        })
    );
    let serialized = sanitized.document.to_string();
    assert!(!serialized.contains("valor-do-campo"));
    assert!(!serialized.contains("CONTEUDO-DISCO-NAO-EXPORTAR"));
    assert!(serialized.contains(&*file_path.to_string_lossy()));
    assert_eq!(sanitized.stripped_count, 4);
}

#[test]
fn export_clears_sensitive_text_fields_in_multipart_upload() {
    let upload = json!({
        "type": "multipart",
        "fields": [
            {"type": "text", "name": "password", "value": "sintetico-senha"},
            {"type": "text", "name": "api_key", "value": "sintetico-chave"},
            {"type": "text", "name": "chave", "value": "sintetico-regra"},
            {"type": "text", "name": "publico", "value": "visivel"}
        ]
    });
    let request = json!({
        "id": "r1",
        "auth_type": "API key na URL",
        "auth_name": "chave",
        "upload": upload
    });
    let doc = json!({
        "version": 2,
        "collections": [{"id": "c", "requests": [request]}],
        "drafts": [{"id": "d", "request": request}]
    });

    let export = sanitize_workspace_for_export(&doc);
    for pointer in [
        "/collections/0/requests/0/upload",
        "/drafts/0/request/upload",
    ] {
        let fields = export.document.pointer(pointer).unwrap()["fields"]
            .as_array()
            .unwrap();
        for (index, name) in ["password", "api_key", "chave"].into_iter().enumerate() {
            assert_eq!(fields[index]["name"], name);
            assert_eq!(fields[index]["value"], "");
        }
        assert_eq!(fields[3]["name"], "publico");
        assert_eq!(fields[3]["value"], "visivel");
    }
    // Três campos sensíveis por requisição e por rascunho.
    assert_eq!(export.stripped_count, 6);
}

#[test]
fn export_preserves_references_and_variable_only_text_in_upload() {
    let doc = json!({
        "version": 2,
        "collections": [{
            "id": "c",
            "requests": [{
                "id": "r",
                "upload": {
                    "type": "multipart",
                    "fields": [
                        {"type": "text", "name": "password",
                         "value": "myhttp-secret://env/CI_TOKEN"},
                        {"type": "text", "name": "token",
                         "value": "Bearer myhttp-secret://env/OTHER"},
                        {"type": "text", "name": "api_key", "value": "{{token}}"},
                        {"type": "text", "name": "secret", "value": "{{ a }} {{ b }}"},
                        {"type": "text", "name": "senha", "value": "prefixo-{{token}}"},
                        {"type": "text", "name": "passwd", "value": ""}
                    ]
                }
            }]
        }]
    });

    let export = sanitize_workspace_for_export(&doc);
    let fields = export.document["collections"][0]["requests"][0]["upload"]["fields"]
        .as_array()
        .unwrap();
    assert_eq!(fields[0]["value"], "myhttp-secret://env/CI_TOKEN");
    assert_eq!(fields[1]["value"], "Bearer myhttp-secret://env/OTHER");
    assert_eq!(fields[2]["value"], "{{token}}");
    assert_eq!(fields[3]["value"], "{{ a }} {{ b }}");
    assert_eq!(fields[4]["value"], "");
    assert_eq!(fields[5]["value"], "");
    assert_eq!(export.stripped_count, 1);
    assert_eq!(export.preserved_references, 2);
}

#[test]
fn export_keeps_upload_file_fields_and_non_sensitive_text_unchanged() {
    let doc = json!({
        "version": 2,
        "collections": [{
            "id": "c",
            "requests": [
                {
                    "id": "multipart",
                    "upload": {
                        "type": "multipart",
                        "fields": [
                            {"type": "text", "name": "descricao", "value": "sintetico-visivel"},
                            {"type": "file", "name": "password",
                             "path": "/tmp/sintetico-password.bin",
                             "file_name": "segredo.bin",
                             "content_type": "application/octet-stream"},
                            {"type": "file", "name": "anexo", "path": "/tmp/anexo.bin"}
                        ]
                    }
                },
                {
                    "id": "single",
                    "upload": {"type": "file", "path": "/tmp/sintetico-unico.bin"}
                }
            ]
        }]
    });

    let export = sanitize_workspace_for_export(&doc);
    assert_eq!(export.document, doc);
    assert_eq!(export.stripped_count, 0);
    assert_eq!(export.preserved_references, 0);
}

#[test]
fn export_sanitization_does_not_mutate_source_upload_workspace() {
    let doc = json!({
        "version": 2,
        "collections": [{
            "id": "c",
            "requests": [{
                "id": "r",
                "upload": {
                    "type": "multipart",
                    "fields": [
                        {"type": "text", "name": "password", "value": "sintetico-original"},
                        {"type": "file", "name": "anexo", "path": "/tmp/a.bin"}
                    ]
                }
            }]
        }],
        "drafts": [{
            "id": "d",
            "request": {
                "upload": {
                    "type": "multipart",
                    "fields": [
                        {"type": "text", "name": "token", "value": "sintetico-rascunho"}
                    ]
                }
            }
        }]
    });
    let original = doc.clone();

    let export = sanitize_workspace_for_export(&doc);
    assert_eq!(doc, original);
    assert_eq!(
        export.document["collections"][0]["requests"][0]["upload"]["fields"][0]["value"],
        ""
    );
    assert_eq!(
        export.document["drafts"][0]["request"]["upload"]["fields"][0]["value"],
        ""
    );
    assert_eq!(export.stripped_count, 2);
}

#[test]
fn export_uses_the_rules_of_the_collection_that_now_holds_a_moved_draft_request() {
    let request = json!({
        "id": "r",
        "url": "https://example.invalid/?original=sintetico-um&atual=sintetico-dois&livre=visivel"
    });
    let doc = json!({
        "collections": [
            {"id": "orig", "auth_type": "API key na URL", "auth_name": "original", "requests": []},
            {"id": "atual", "auth_type": "API key na URL", "auth_name": "atual",
             "requests": [{"id": "r"}]}
        ],
        "drafts": [{"id": "d", "collection_id": "orig", "request": request}]
    });

    let export = sanitize_workspace_for_export(&doc);
    assert_eq!(
        export.document["drafts"][0]["request"]["url"],
        "https://example.invalid/?original=&atual=&livre=visivel"
    );
    assert_eq!(export.stripped_count, 2);
}

#[test]
fn export_removes_sensitive_query_values_from_urls_stored_in_variables() {
    let doc = json!({
        "collections": [{
            "id": "c",
            "auth_type": "API key na URL",
            "auth_name": "chave",
            "variables": {
                "baseUrl": "https://example.invalid/?chave=sintetico-um&token=sintetico-dois&q=visivel",
                "outra": "https://example.invalid/?token=sintetico-tres&q=visivel",
                "texto": "prefixo https://example.invalid/?token=sintetico-quatro"
            }
        }],
        "environments": [{
            "id": "e",
            "variables": {
                "baseUrl": "https://example.invalid/?chave=sintetico-cinco&api_key=sintetico-seis&q=visivel",
                "valor": "sintetico-nao-url"
            }
        }]
    });

    let export = sanitize_workspace_for_export(&doc);
    let variables = &export.document["collections"][0]["variables"];
    assert_eq!(
        variables["baseUrl"],
        "https://example.invalid/?chave=&token=&q=visivel"
    );
    assert_eq!(
        variables["outra"],
        "https://example.invalid/?token=&q=visivel"
    );
    assert_eq!(
        variables["texto"],
        "prefixo https://example.invalid/?token=sintetico-quatro"
    );
    // Fora de uma coleção, valem só os nomes sensíveis padrão.
    let environment = &export.document["environments"][0]["variables"];
    assert_eq!(
        environment["baseUrl"],
        "https://example.invalid/?chave=sintetico-cinco&api_key=&q=visivel"
    );
    assert_eq!(environment["valor"], "sintetico-nao-url");
    assert_eq!(export.stripped_count, 4);
}

#[test]
fn export_clears_disabled_and_secret_desktop_variables() {
    let doc = json!({
        "version": 2,
        "desktop_disabled_variables": [
            {"name": "token", "value": "sintetico-um", "secret": false},
            {"name": "publico", "value": "sintetico-dois", "secret": true},
            {"name": "publico", "value": "sintetico-tres", "secret": false},
            {"name": "referencia", "value": "myhttp-secret://env/CI_TOKEN", "secret": true}
        ],
        "desktop_secret_variables": ["baseUrl"],
        "environments": [{
            "id": "e",
            "variables": {
                "baseUrl": "https://example.invalid",
                "token": "sintetico-quatro",
                "publico": "sintetico-cinco"
            }
        }]
    });

    let export = sanitize_workspace_for_export(&doc);
    let disabled = &export.document["desktop_disabled_variables"];
    assert_eq!(disabled[0]["value"], "");
    assert_eq!(disabled[1]["value"], "");
    assert_eq!(disabled[2]["value"], "sintetico-tres");
    assert_eq!(disabled[3]["value"], "myhttp-secret://env/CI_TOKEN");
    let variables = &export.document["environments"][0]["variables"];
    assert_eq!(variables["baseUrl"], "");
    assert_eq!(variables["token"], "");
    assert_eq!(variables["publico"], "sintetico-cinco");
    assert_eq!(export.stripped_count, 4);
    assert_eq!(export.preserved_references, 1);
}

#[test]
fn migration_accepts_draft_without_request() {
    let bytes = serde_json::to_vec(&json!({
        "version": 2,
        "drafts": [{"id": "d"}]
    }))
    .unwrap();
    let plan = plan_workspace_migration(&bytes, None).unwrap();
    assert!(plan.candidates.is_empty());
}

#[test]
fn export_clears_disabled_variable_listed_in_desktop_secret_variables() {
    let doc = json!({
        "version": 2,
        "desktop_secret_variables": ["credencialCustom"],
        "desktop_disabled_variables": [
            {"name": "credencialCustom", "value": "sintetico-oculto", "secret": false},
            {"name": "credencialOutra", "value": "sintetico-visivel", "secret": false}
        ]
    });

    let export = sanitize_workspace_for_export(&doc);
    let disabled = &export.document["desktop_disabled_variables"];
    assert_eq!(disabled[0]["value"], "");
    assert_eq!(disabled[1]["value"], "sintetico-visivel");
    assert_eq!(export.stripped_count, 1);
}

#[test]
fn export_sanitizes_urls_in_disabled_variables() {
    let doc = json!({
        "version": 2,
        "desktop_disabled_variables": [
            {"name": "baseUrl", "secret": false,
             "value": "https://u:sintetico-senha@example.invalid/?token=sintetico-token&q=visivel"}
        ],
        "collections": [{
            "id": "c",
            "auth_type": "API key na URL",
            "auth_name": "chave",
            "desktop_disabled_variables": [
                {"name": "outraUrl", "secret": false,
                 "value": "https://example.invalid/?chave=sintetico-chave&q=visivel"}
            ]
        }]
    });

    let export = sanitize_workspace_for_export(&doc);
    assert_eq!(
        export.document["desktop_disabled_variables"][0]["value"],
        "https://example.invalid/?token=&q=visivel"
    );
    assert_eq!(
        export.document["collections"][0]["desktop_disabled_variables"][0]["value"],
        "https://example.invalid/?chave=&q=visivel"
    );
    assert_eq!(export.stripped_count, 3);
}

#[test]
fn export_handles_template_scheme_and_ignores_url_text() {
    let doc = json!({
        "environments": [{"variables": {
            "baseUrl": "{{ esquema }}://u:sintetico-senha@host/p",
            "destino": "destino=https://example.invalid/p?token=sintetico-token"
        }}]
    });

    let export = sanitize_workspace_for_export(&doc);
    let variables = &export.document["environments"][0]["variables"];
    assert_eq!(variables["baseUrl"], "{{ esquema }}://host/p");
    assert_eq!(
        variables["destino"],
        "destino=https://example.invalid/p?token=sintetico-token"
    );
    assert_eq!(export.stripped_count, 1);
}

#[test]
fn export_sanitizes_url_copied_to_request_name() {
    let url = "https://u:sintetico-senha@example.invalid/?chave=sintetico-chave&sig=sintetico-sig&q=visivel";
    let clean = "https://example.invalid/?chave=&sig=&q=visivel";
    let doc = json!({
        "collections": [{
            "id": "c",
            "name": "https://example.invalid/?token=sintetico-colecao",
            "auth_type": "API key na URL",
            "auth_name": "chave",
            "requests": [
                {"name": url, "url": url},
                {"name": "Renovar ?token=abc", "url": ""}
            ]
        }],
        "drafts": [{"collection_id": "c", "request": {"name": url, "url": url}}]
    });

    let export = sanitize_workspace_for_export(&doc);
    let collection = &export.document["collections"][0];
    assert_eq!(collection["requests"][0]["name"], clean);
    assert_eq!(export.document["drafts"][0]["request"]["name"], clean);
    assert_eq!(collection["requests"][1]["name"], "Renovar ?token=abc");
    assert_eq!(collection["name"], doc["collections"][0]["name"]);
    for location in [
        "workspace.collections[0].requests[0].name",
        "workspace.drafts[0].request.name",
    ] {
        assert!(export.stripped_locations.iter().any(|l| l == location));
    }
}

#[test]
fn hyphenated_sensitive_variable_names_are_recognized() {
    let doc = json!({
        "version": 2,
        "environments": [{
            "id": "e",
            "variables": {
                "api-key": "sintetico-api",
                "private-key": "sintetico-private",
                "publico": "sintetico-publico"
            }
        }]
    });

    let bytes = serde_json::to_vec(&doc).unwrap();
    let plan = plan_workspace_migration(&bytes, None).unwrap();
    let ids: Vec<_> = plan.candidates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["env:e:api-key", "env:e:private-key"]);

    let export = sanitize_workspace_for_export(&doc);
    let variables = &export.document["environments"][0]["variables"];
    assert_eq!(variables["api-key"], "");
    assert_eq!(variables["private-key"], "");
    assert_eq!(variables["publico"], "sintetico-publico");
    assert_eq!(export.stripped_count, 2);
}
