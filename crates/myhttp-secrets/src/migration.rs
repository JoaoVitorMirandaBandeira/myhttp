use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use tempfile::NamedTempFile;

use crate::error::SecretError;
use crate::redaction::is_sensitive_variable_name;
use crate::reference::{SecretRef, SecretValue, mask_secret_str};
use crate::store::SecretStore;

/// Localização de um segredo encontrado no workspace antes da migração.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum SecretLocation {
    RequestAuth {
        collection_id: String,
        request_id: String,
        request_name: String,
        auth_type: String,
    },
    DraftRequestAuth {
        draft_id: String,
        request_id: String,
        request_name: String,
        auth_type: String,
    },
    EnvironmentVariable {
        environment_id: String,
        environment_name: String,
        key: String,
    },
    CollectionVariable {
        collection_id: String,
        collection_name: String,
        key: String,
    },
}

/// Item candidato à migração para revisão explícita antes de gravar no cofre e no workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrationCandidate {
    pub id: String,
    pub location: SecretLocation,
    pub suggested_ref: SecretRef,
    pub masked_preview: String,
    pub reason: String,
}

/// Orientação acionável sobre backups antigos que ainda mantêm credenciais em texto claro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupGuidance {
    pub legacy_backups: Vec<PathBuf>,
    pub summary: String,
    pub steps: Vec<String>,
}

/// Plano revisável de separação de credenciais do workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrationPlan {
    pub candidates: Vec<MigrationCandidate>,
    pub already_migrated: usize,
    pub backup_guidance: BackupGuidance,
}

/// Resultado da aplicação seletiva da migração.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrationOutcome {
    pub migrated_count: usize,
    pub skipped_count: usize,
    pub backup_guidance: BackupGuidance,
}

struct FoundSecret {
    candidate: MigrationCandidate,
    plaintext: SecretValue,
    target: TargetSlot,
}

enum TargetSlot {
    RequestAuth {
        collection_index: usize,
        request_index: usize,
    },
    DraftRequestAuth {
        draft_index: usize,
    },
    EnvironmentVar {
        environment_index: usize,
        key: String,
    },
    CollectionVar {
        collection_index: usize,
        key: String,
    },
}

/// Inspeciona o workspace em modo somente leitura e monta o plano revisável de migração.
pub fn plan_workspace_migration(
    bytes: &[u8],
    workspace_path: Option<&Path>,
) -> Result<MigrationPlan, SecretError> {
    let document: Value =
        serde_json::from_slice(bytes).map_err(|_| SecretError::InvalidWorkspace)?;
    let (found, already_migrated) = scan_workspace(&document)?;
    let candidates = found.into_iter().map(|item| item.candidate).collect();
    let backup_guidance = build_backup_guidance(workspace_path);
    Ok(MigrationPlan {
        candidates,
        already_migrated,
        backup_guidance,
    })
}

/// Grava os segredos aprovados no cofre e substitui os valores por referências de forma atômica.
pub fn apply_workspace_migration(
    workspace_path: &Path,
    selected_ids: Option<&BTreeSet<String>>,
    store: &dyn SecretStore,
) -> Result<MigrationOutcome, SecretError> {
    let canonical = workspace_path.canonicalize()?;
    if !canonical.metadata()?.is_file() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "workspace sem arquivo regular").into(),
        );
    }
    let directory = canonical.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "workspace sem diretório pai")
    })?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(adjacent_path(&canonical, ".lock"))?;
    lock.lock()?;

    let original = fs::read(&canonical)?;
    let mut document: Value =
        serde_json::from_slice(&original).map_err(|_| SecretError::InvalidWorkspace)?;
    let (found, _) = scan_workspace(&document)?;

    let mut written = Vec::new();
    let update = (|| {
        let mut skipped = 0;
        for item in found {
            if selected_ids.is_some_and(|ids| !ids.contains(&item.candidate.id)) {
                skipped += 1;
                continue;
            }
            let id = new_keyring_id()?;
            let reference = SecretRef::keyring(&id)?;
            let label = format!("myhttp · {}", item.candidate.id);
            store.set(&id, &label, &item.plaintext)?;
            written.push(id);
            apply_reference(&mut document, &item.target, &reference)?;
        }

        if !written.is_empty() {
            let mut temp = NamedTempFile::new_in(directory)?;
            serde_json::to_writer_pretty(temp.as_file_mut(), &document)
                .map_err(|err| SecretError::Backend(err.to_string()))?;
            temp.write_all(b"\n")?;
            temp.as_file().sync_all()?;
            if fs::read(&canonical)? != original {
                return Err(SecretError::WorkspaceChanged);
            }
            temp.persist(&canonical).map_err(|err| err.error)?;
        }
        Ok(skipped)
    })();
    let skipped_count = match update {
        Ok(skipped) => skipped,
        Err(error) => {
            for id in &written {
                let _ = store.delete(id);
            }
            return Err(error);
        }
    };
    let migrated_count = written.len();
    if migrated_count > 0 {
        File::open(directory)?.sync_all()?;
    }

    Ok(MigrationOutcome {
        migrated_count,
        skipped_count,
        backup_guidance: build_backup_guidance(Some(&canonical)),
    })
}

fn new_keyring_id() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut id = String::from("secret-");
    for byte in bytes {
        let _ = write!(id, "{byte:02x}");
    }
    Ok(id)
}

fn scan_workspace(document: &Value) -> Result<(Vec<FoundSecret>, usize), SecretError> {
    if !document.is_object() {
        return Err(SecretError::InvalidWorkspace);
    }
    let mut found = Vec::new();
    let mut already_migrated = 0_usize;
    let mut used_ref_ids = BTreeSet::new();
    // IDs de candidato são reservados antes de qualquer `continue`: um item já migrado continua
    // ocupando o seu, e os repetidos não mudam de identificador entre uma execução e outra.
    let mut used_candidate_ids = BTreeSet::new();

    if let Some(collections) = document.get("collections").and_then(Value::as_array) {
        for (col_idx, collection) in collections.iter().enumerate() {
            let col_id = str_or(collection.get("id"), &format!("col-{col_idx}"));
            let col_name = str_or(collection.get("name"), &col_id);

            if let Some(vars) = collection.get("variables").and_then(Value::as_object) {
                for (key, value) in vars {
                    let id =
                        reserve_unique(&format!("col:{col_id}:{key}"), &mut used_candidate_ids);
                    let Some(raw) = value.as_str() else {
                        continue;
                    };
                    if raw.is_empty() {
                        continue;
                    }
                    if SecretRef::parse(raw).is_ok() {
                        already_migrated += 1;
                        continue;
                    }
                    if !is_sensitive_variable_name(key) {
                        continue;
                    }
                    let suggested_ref = unique_keyring_ref(&id, &mut used_ref_ids)?;
                    found.push(FoundSecret {
                        candidate: MigrationCandidate {
                            id,
                            location: SecretLocation::CollectionVariable {
                                collection_id: col_id.clone(),
                                collection_name: col_name.clone(),
                                key: key.clone(),
                            },
                            suggested_ref,
                            masked_preview: mask_secret_str(raw),
                            reason: format!(
                                "Variável sensível `{key}` em texto claro na coleção `{col_name}`."
                            ),
                        },
                        plaintext: SecretValue::new(raw),
                        target: TargetSlot::CollectionVar {
                            collection_index: col_idx,
                            key: key.clone(),
                        },
                    });
                }
            }

            if let Some(requests) = collection.get("requests").and_then(Value::as_array) {
                for (req_idx, request) in requests.iter().enumerate() {
                    let req_id = str_or(request.get("id"), &format!("req-{req_idx}"));
                    let req_name = str_or(request.get("name"), &req_id);
                    let id = reserve_unique(&format!("req:{req_id}:auth"), &mut used_candidate_ids);
                    let auth_type = str_or(request.get("auth_type"), "Nenhuma");
                    if auth_type == "Nenhuma" {
                        continue;
                    }
                    let Some(raw) = request.get("auth_value").and_then(Value::as_str) else {
                        continue;
                    };
                    if raw.is_empty() {
                        continue;
                    }
                    if SecretRef::parse(raw).is_ok() {
                        already_migrated += 1;
                        continue;
                    }
                    let suggested_ref = unique_keyring_ref(&id, &mut used_ref_ids)?;
                    found.push(FoundSecret {
                        candidate: MigrationCandidate {
                            id,
                            location: SecretLocation::RequestAuth {
                                collection_id: col_id.clone(),
                                request_id: req_id,
                                request_name: req_name.clone(),
                                auth_type: auth_type.clone(),
                            },
                            suggested_ref,
                            masked_preview: mask_secret_str(raw),
                            reason: format!(
                                "Credencial `{auth_type}` em texto claro na requisição `{req_name}`."
                            ),
                        },
                        plaintext: SecretValue::new(raw),
                        target: TargetSlot::RequestAuth {
                            collection_index: col_idx,
                            request_index: req_idx,
                        },
                    });
                }
            }
        }
    }

    if let Some(drafts) = document.get("drafts").and_then(Value::as_array) {
        for (draft_idx, draft) in drafts.iter().enumerate() {
            let Some(draft_obj) = draft.as_object() else {
                continue;
            };
            let Some(request) = draft_obj.get("request").and_then(Value::as_object) else {
                continue;
            };
            let Some(draft_id) = draft_obj.get("id").and_then(Value::as_str) else {
                continue;
            };
            let id = reserve_unique(&format!("draft:{draft_id}:auth"), &mut used_candidate_ids);
            let req_id = str_or(request.get("id"), &format!("draft-{draft_idx}"));
            let req_name = str_or(request.get("name"), &req_id);
            let auth_type = str_or(request.get("auth_type"), "Nenhuma");
            if auth_type == "Nenhuma" {
                continue;
            }
            let Some(raw) = request.get("auth_value").and_then(Value::as_str) else {
                continue;
            };
            if raw.is_empty() {
                continue;
            }
            if SecretRef::parse(raw).is_ok() {
                already_migrated += 1;
                continue;
            }
            let suggested_ref = unique_keyring_ref(&id, &mut used_ref_ids)?;
            found.push(FoundSecret {
                candidate: MigrationCandidate {
                    id,
                    location: SecretLocation::DraftRequestAuth {
                        draft_id: draft_id.to_owned(),
                        request_id: req_id,
                        request_name: req_name.clone(),
                        auth_type: auth_type.clone(),
                    },
                    suggested_ref,
                    masked_preview: mask_secret_str(raw),
                    reason: format!(
                        "Credencial `{auth_type}` em texto claro no rascunho `{draft_id}`."
                    ),
                },
                plaintext: SecretValue::new(raw),
                target: TargetSlot::DraftRequestAuth {
                    draft_index: draft_idx,
                },
            });
        }
    }

    if let Some(environments) = document.get("environments").and_then(Value::as_array) {
        for (env_idx, environment) in environments.iter().enumerate() {
            let env_id = str_or(environment.get("id"), &format!("env-{env_idx}"));
            let env_name = str_or(environment.get("name"), &env_id);
            if let Some(vars) = environment.get("variables").and_then(Value::as_object) {
                for (key, value) in vars {
                    let id =
                        reserve_unique(&format!("env:{env_id}:{key}"), &mut used_candidate_ids);
                    let Some(raw) = value.as_str() else {
                        continue;
                    };
                    if raw.is_empty() {
                        continue;
                    }
                    if SecretRef::parse(raw).is_ok() {
                        already_migrated += 1;
                        continue;
                    }
                    if !is_sensitive_variable_name(key) {
                        continue;
                    }
                    let suggested_ref = unique_keyring_ref(&id, &mut used_ref_ids)?;
                    found.push(FoundSecret {
                        candidate: MigrationCandidate {
                            id,
                            location: SecretLocation::EnvironmentVariable {
                                environment_id: env_id.clone(),
                                environment_name: env_name.clone(),
                                key: key.clone(),
                            },
                            suggested_ref,
                            masked_preview: mask_secret_str(raw),
                            reason: format!(
                                "Variável sensível `{key}` em texto claro no ambiente `{env_name}`."
                            ),
                        },
                        plaintext: SecretValue::new(raw),
                        target: TargetSlot::EnvironmentVar {
                            environment_index: env_idx,
                            key: key.clone(),
                        },
                    });
                }
            }
        }
    }

    Ok((found, already_migrated))
}

fn apply_reference(
    document: &mut Value,
    target: &TargetSlot,
    reference: &SecretRef,
) -> Result<(), SecretError> {
    let ref_value = Value::String(reference.to_string());
    match target {
        TargetSlot::RequestAuth {
            collection_index,
            request_index,
        } => {
            let slot = document
                .get_mut("collections")
                .and_then(|v| v.get_mut(*collection_index))
                .and_then(|v| v.get_mut("requests"))
                .and_then(|v| v.get_mut(*request_index))
                .and_then(|v| v.get_mut("auth_value"))
                .ok_or(SecretError::InvalidWorkspace)?;
            *slot = ref_value;
        }
        TargetSlot::EnvironmentVar {
            environment_index,
            key,
        } => {
            let vars = document
                .get_mut("environments")
                .and_then(|v| v.get_mut(*environment_index))
                .and_then(|v| v.get_mut("variables"))
                .and_then(Value::as_object_mut)
                .ok_or(SecretError::InvalidWorkspace)?;
            vars.insert(key.clone(), ref_value);
        }
        TargetSlot::CollectionVar {
            collection_index,
            key,
        } => {
            let vars = document
                .get_mut("collections")
                .and_then(|v| v.get_mut(*collection_index))
                .and_then(|v| v.get_mut("variables"))
                .and_then(Value::as_object_mut)
                .ok_or(SecretError::InvalidWorkspace)?;
            vars.insert(key.clone(), ref_value);
        }
        TargetSlot::DraftRequestAuth { draft_index } => {
            let slot = document
                .get_mut("drafts")
                .and_then(|v| v.get_mut(*draft_index))
                .and_then(|v| v.get_mut("request"))
                .and_then(|v| v.get_mut("auth_value"))
                .ok_or(SecretError::InvalidWorkspace)?;
            *slot = ref_value;
        }
    }
    Ok(())
}

fn unique_keyring_ref(
    raw_id: &str,
    used_ids: &mut BTreeSet<String>,
) -> Result<SecretRef, SecretError> {
    let base: String = raw_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '-') {
                ch
            } else {
                '-'
            }
        })
        .take(116)
        .collect();
    let base = if base.is_empty() {
        "secret"
    } else {
        base.as_str()
    };
    SecretRef::keyring(reserve_unique(base, used_ids))
}

/// Devolve `base`, ou `base-2`, `base-3`... se já estiver em uso, e reserva o resultado.
fn reserve_unique(base: &str, used_ids: &mut BTreeSet<String>) -> String {
    let mut candidate = base.to_owned();
    let mut suffix = 2_usize;
    while !used_ids.insert(candidate.clone()) {
        candidate = format!("{base}-{suffix}");
        suffix += 1;
    }
    candidate
}

fn str_or(value: Option<&Value>, fallback: &str) -> String {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn adjacent_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    name.into()
}

fn build_backup_guidance(workspace_path: Option<&Path>) -> BackupGuidance {
    let mut legacy_backups = Vec::new();
    if let Some(path) = workspace_path {
        for suffix in [".v1.bak", ".bak"] {
            let candidate = adjacent_path(path, suffix);
            if candidate.exists() {
                legacy_backups.push(candidate);
            }
        }
    }
    let summary = if legacy_backups.is_empty() {
        "Backups antigos (como workspace.json.v1.bak) preservam valores em texto claro se existirem.".to_owned()
    } else {
        format!(
            "Foram encontrados {} arquivo(s) de backup antigo(s) que ainda podem conter credenciais em texto claro.",
            legacy_backups.len()
        )
    };
    let steps = vec![
        "1. Revise as referências propostas e confirme que o cofre do sistema está disponível antes de gravar.".to_owned(),
        "2. Após migrar, valide o envio das requisições principais antes de descartar qualquer backup.".to_owned(),
        "3. Remova com segurança arquivos `.v1.bak` antigos se não precisar mais reverter para a versão anterior, pois eles mantêm valores antigos em texto claro.".to_owned(),
        "4. Se algum backup antigo tiver sido compartilhado ou copiado para fora da máquina, considere rotacionar os tokens envolvidos.".to_owned(),
    ];
    BackupGuidance {
        legacy_backups,
        summary,
        steps,
    }
}
