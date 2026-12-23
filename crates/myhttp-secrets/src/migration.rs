use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use tempfile::NamedTempFile;

use crate::error::SecretError;
use crate::redaction::{
    API_HEADER_RULE, draft_rule_names, is_header_reference, is_sensitive_header,
    is_sensitive_variable_name, rule_names, split_header_line,
};
use crate::reference::{SECRET_REF_PREFIX, SecretRef, SecretValue, mask_secret_str};
use crate::store::SecretStore;

/// Localização de um segredo encontrado no workspace antes da migração.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum SecretLocation {
    CollectionAuth {
        collection_id: String,
        collection_name: String,
        auth_type: String,
    },
    FolderAuth {
        collection_id: String,
        folder_id: String,
        path: String,
        auth_type: String,
    },
    /// Linha de `headers` da coleção, herdada pelas requisições.
    CollectionHeader {
        collection_id: String,
        collection_name: String,
        header: String,
    },
    /// Linha de `headers` de uma pasta, herdada pelas requisições dela e das internas.
    FolderHeader {
        collection_id: String,
        folder_id: String,
        path: String,
        header: String,
    },
    FolderVariable {
        collection_id: String,
        folder_id: String,
        path: String,
        key: String,
    },
    RequestVariable {
        collection_id: String,
        request_id: String,
        request_name: String,
        key: String,
    },
    DraftRequestVariable {
        draft_id: String,
        request_id: String,
        request_name: String,
        key: String,
    },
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
    RequestHeader {
        collection_id: String,
        request_id: String,
        request_name: String,
        header: String,
    },
    DraftRequestHeader {
        draft_id: String,
        request_id: String,
        request_name: String,
        header: String,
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
    /// Cópia do workspace anterior, com os valores em claro. `None` se nada foi gravado.
    pub backup: Option<PathBuf>,
    pub backup_guidance: BackupGuidance,
    /// Falha ao sincronizar o diretório depois da troca. A migração já está aplicada.
    pub sync_error: Option<String>,
}

struct FoundSecret {
    candidate: MigrationCandidate,
    plaintext: SecretValue,
    target: Target,
}

/// Onde a referência entra no documento.
struct Target {
    /// JSON Pointer do campo.
    pointer: String,
    /// Em `headers`, a linha cujo valor é trocado; nos demais, o campo inteiro é substituído.
    header_line: Option<usize>,
}

impl Target {
    fn field(pointer: String) -> Self {
        Self {
            pointer,
            header_line: None,
        }
    }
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
///
/// Antes de substituir o arquivo, guarda os bytes originais num backup privado ao lado dele.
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
    let mut backup = None;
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
            let slot = document
                .pointer_mut(&item.target.pointer)
                .ok_or(SecretError::InvalidWorkspace)?;
            let reference = reference.to_string();
            let updated = match item.target.header_line {
                Some(line) => {
                    let text = slot.as_str().ok_or(SecretError::InvalidWorkspace)?;
                    replace_header_value(text, line, &reference)
                }
                None => reference,
            };
            *slot = Value::String(updated);
        }

        if !written.is_empty() {
            let mut temp = NamedTempFile::new_in(directory)?;
            serde_json::to_writer_pretty(temp.as_file_mut(), &document)
                .map_err(|err| SecretError::Backend(err.to_string()))?;
            temp.write_all(b"\n")?;
            temp.as_file().sync_all()?;
            backup = Some(write_backup(&canonical, directory, &original)?);
            File::open(directory)?.sync_all()?;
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
            // O workspace não mudou: a cópia só deixaria mais um arquivo com os valores em claro.
            if let Some(path) = &backup {
                let _ = fs::remove_file(path);
            }
            return Err(error);
        }
    };
    let migrated_count = written.len();
    // A troca já aconteceu: falhar aqui não desfaz nada, então a falha vira aviso.
    let sync_error = if migrated_count > 0 {
        File::open(directory)
            .and_then(|dir| dir.sync_all())
            .err()
            .map(|error| error.to_string())
    } else {
        None
    };

    Ok(MigrationOutcome {
        migrated_count,
        skipped_count,
        backup,
        backup_guidance: build_backup_guidance(Some(&canonical)),
        sync_error,
    })
}

/// Caminho do backup de número `number`: `.bak`, depois `.2.bak`, `.3.bak`...
fn backup_path(workspace: &Path, number: u32) -> PathBuf {
    if number == 1 {
        adjacent_path(workspace, ".bak")
    } else {
        adjacent_path(workspace, &format!(".{number}.bak"))
    }
}

/// Grava os bytes originais em um arquivo `0600` novo, sem sobrescrever backups anteriores.
fn write_backup(workspace: &Path, directory: &Path, original: &[u8]) -> io::Result<PathBuf> {
    let mut temp = NamedTempFile::new_in(directory)?;
    temp.write_all(original)?;
    temp.as_file().sync_all()?;
    let mut number = 1;
    loop {
        let path = backup_path(workspace, number);
        match temp.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                temp = error.file;
                number += 1;
            }
            Err(error) => return Err(error.error),
        }
    }
}

/// Backups `.N.bak` existentes, em ordem, mesmo que os anteriores já tenham sido apagados.
fn numbered_backups(workspace: &Path) -> Vec<PathBuf> {
    // Compara bytes: o nome do workspace pode não ser UTF-8, e os backups continuam listáveis.
    let Some(name) = workspace.file_name().map(OsStr::as_bytes) else {
        return Vec::new();
    };
    let directory = workspace
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut numbers: Vec<u32> = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name();
            let digits = file
                .as_bytes()
                .strip_prefix(name)?
                .strip_prefix(b".")?
                .strip_suffix(b".bak")?;
            let digits = std::str::from_utf8(digits).ok()?;
            let number: u32 = digits.parse().ok()?;
            (number >= 2 && number.to_string() == digits).then_some(number)
        })
        .collect();
    numbers.sort_unstable();
    numbers
        .into_iter()
        .map(|number| backup_path(workspace, number))
        .collect()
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

#[derive(Default)]
struct Scan {
    found: Vec<FoundSecret>,
    already_migrated: usize,
    used_ref_ids: BTreeSet<String>,
    // IDs de candidato são reservados mesmo sem segredo a migrar: um item já migrado continua
    // ocupando o seu, e os repetidos não mudam de identificador entre uma execução e outra.
    used_candidate_ids: BTreeSet<String>,
}

impl Scan {
    fn scope(
        &mut self,
        node: &Value,
        path: &str,
        prefix: &str,
        auth: Option<SecretLocation>,
        variable: impl Fn(&str) -> SecretLocation,
    ) -> Result<(), SecretError> {
        if let Some(vars) = node.get("variables").and_then(Value::as_object) {
            for (key, value) in vars {
                let location = variable(key);
                let id = match location {
                    SecretLocation::EnvironmentVariable { .. }
                    | SecretLocation::CollectionVariable { .. } => format!("{prefix}:{key}"),
                    _ => format!("{prefix}:var:{key}"),
                };
                let id = reserve_unique(&id, &mut self.used_candidate_ids);
                let Some(raw) = value.as_str() else { continue };
                if SecretRef::parse(raw).is_ok() {
                    self.already_migrated += 1;
                } else if is_sensitive_variable_name(key) {
                    // JSON Pointer usa índices, pois os IDs de pastas podem se repetir.
                    let escaped = key.replace('~', "~0").replace('/', "~1");
                    self.add(
                        raw,
                        id,
                        location,
                        Target::field(format!("{path}/variables/{escaped}")),
                        format!("Variável sensível `{key}` em texto claro."),
                    )?;
                }
            }
        }
        if let Some(location) = auth {
            let id = match location {
                SecretLocation::CollectionAuth { .. } => format!("auth:{prefix}"),
                _ => format!("{prefix}:auth"),
            };
            let id = reserve_unique(&id, &mut self.used_candidate_ids);
            let Some(raw) = node.get("auth_value").and_then(Value::as_str) else {
                return Ok(());
            };
            if SecretRef::parse(raw).is_ok() {
                self.already_migrated += 1;
            } else {
                self.add(
                    raw,
                    id,
                    location,
                    Target::field(format!("{path}/auth_value")),
                    "Credencial de autenticação em texto claro.".into(),
                )?;
            }
        }
        Ok(())
    }

    /// Procura credenciais no texto de `headers` de uma requisição, coleção ou pasta, único formato
    /// que o envio lê.
    fn headers(
        &mut self,
        node: &Value,
        path: &str,
        prefix: &str,
        inherited: &[String],
        location: impl Fn(&str) -> SecretLocation,
    ) -> Result<(), SecretError> {
        let Some(text) = node["headers"].as_str() else {
            return Ok(());
        };
        let mut custom = inherited.to_vec();
        if let Some(fields) = node.as_object() {
            custom.extend(rule_names(fields, API_HEADER_RULE, None));
        }
        for (line, content) in text.split('\n').enumerate() {
            let Some((name, value)) = split_header_line(content) else {
                continue;
            };
            if name.is_empty() || !is_sensitive_header(name, &custom) {
                continue;
            }
            let id = reserve_unique(
                &format!("{prefix}:header:{name}"),
                &mut self.used_candidate_ids,
            );
            if is_header_reference(value) {
                self.already_migrated += 1;
            } else {
                self.add(
                    value,
                    id,
                    location(name),
                    Target {
                        pointer: format!("{path}/headers"),
                        header_line: Some(line),
                    },
                    format!("Cabeçalho sensível `{name}` em texto claro."),
                )?;
            }
        }
        Ok(())
    }

    fn add(
        &mut self,
        raw: &str,
        id: String,
        location: SecretLocation,
        target: Target,
        reason: String,
    ) -> Result<(), SecretError> {
        // Com variáveis, o envio precisa continuar expandindo o texto: migram-se as que o formam.
        // Uma referência no meio do texto iria para o cofre e seria enviada literalmente.
        if raw.is_empty() || contains_variable(raw) || raw.contains(SECRET_REF_PREFIX) {
            return Ok(());
        }
        let suggested_ref = unique_keyring_ref(&id, &mut self.used_ref_ids)?;
        // O fim de um cabeçalho pode revelar quase todo um token curto ou a senha em `Basic`.
        let masked_preview = if target.header_line.is_some() {
            "••••".to_owned()
        } else {
            // Caracteres de controle não podem chegar à tela: saem antes de contar e mascarar.
            let visible: String = raw.chars().filter(|ch| !ch.is_control()).collect();
            mask_secret_str(&visible)
        };
        self.found.push(FoundSecret {
            candidate: MigrationCandidate {
                id,
                location,
                suggested_ref,
                masked_preview,
                reason,
            },
            plaintext: SecretValue::new(raw),
            target,
        });
        Ok(())
    }
}

fn scan_workspace(document: &Value) -> Result<(Vec<FoundSecret>, usize), SecretError> {
    if !document.is_object() {
        return Err(SecretError::InvalidWorkspace);
    }
    let mut scan = Scan::default();
    let collections = document["collections"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    for (ci, collection) in items(&document["collections"]) {
        let col_id = str_or(collection.get("id"), &format!("col-{ci}"));
        let col_name = str_or(collection.get("name"), &col_id);
        let path = format!("/collections/{ci}");
        scan.scope(
            collection,
            &path,
            &format!("col:{col_id}"),
            Some(SecretLocation::CollectionAuth {
                collection_id: col_id.clone(),
                collection_name: col_name.clone(),
                auth_type: str_or(collection.get("auth_type"), "Herdar"),
            }),
            |key| SecretLocation::CollectionVariable {
                collection_id: col_id.clone(),
                collection_name: col_name.clone(),
                key: key.into(),
            },
        )?;
        scan.headers(collection, &path, &format!("col:{col_id}"), &[], |header| {
            SecretLocation::CollectionHeader {
                collection_id: col_id.clone(),
                collection_name: col_name.clone(),
                header: header.into(),
            }
        })?;

        for (fi, folder) in items(&collection["folders"]) {
            let folder_id = str_or(folder.get("id"), &format!("folder-{fi}"));
            let folder_path = str_or(folder.get("path"), &folder_id);
            scan.scope(
                folder,
                &format!("{path}/folders/{fi}"),
                &format!("folder:{col_id}:{folder_path}"),
                Some(SecretLocation::FolderAuth {
                    collection_id: col_id.clone(),
                    folder_id: folder_id.clone(),
                    path: folder_path.clone(),
                    auth_type: str_or(folder.get("auth_type"), "Herdar"),
                }),
                |key| SecretLocation::FolderVariable {
                    collection_id: col_id.clone(),
                    folder_id: folder_id.clone(),
                    path: folder_path.clone(),
                    key: key.into(),
                },
            )?;
            // Os nomes de API key das pastas de cima valem para esta, como para as requisições.
            let inherited: Vec<String> = collection
                .as_object()
                .into_iter()
                .flat_map(|fields| rule_names(fields, API_HEADER_RULE, Some(folder_path.as_str())))
                .collect();
            scan.headers(
                folder,
                &format!("{path}/folders/{fi}"),
                &format!("folder:{col_id}:{folder_path}"),
                &inherited,
                |header| SecretLocation::FolderHeader {
                    collection_id: col_id.clone(),
                    folder_id: folder_id.clone(),
                    path: folder_path.clone(),
                    header: header.into(),
                },
            )?;
        }
        for (ri, request) in items(&collection["requests"]) {
            let req_id = str_or(request.get("id"), &format!("req-{ri}"));
            let req_name = str_or(request.get("name"), &req_id);
            scan.scope(
                request,
                &format!("{path}/requests/{ri}"),
                &format!("req:{req_id}"),
                Some(SecretLocation::RequestAuth {
                    collection_id: col_id.clone(),
                    request_id: req_id.clone(),
                    request_name: req_name.clone(),
                    auth_type: str_or(request.get("auth_type"), "Nenhuma"),
                }),
                |key| SecretLocation::RequestVariable {
                    collection_id: col_id.clone(),
                    request_id: req_id.clone(),
                    request_name: req_name.clone(),
                    key: key.into(),
                },
            )?;
            let folder = request["folder"].as_str().unwrap_or_default();
            let custom_headers: Vec<String> = collection
                .as_object()
                .into_iter()
                .flat_map(|fields| rule_names(fields, API_HEADER_RULE, Some(folder)))
                .collect();
            scan.headers(
                request,
                &format!("{path}/requests/{ri}"),
                &format!("req:{req_id}"),
                &custom_headers,
                |header| SecretLocation::RequestHeader {
                    collection_id: col_id.clone(),
                    request_id: req_id.clone(),
                    request_name: req_name.clone(),
                    header: header.into(),
                },
            )?;
        }
    }
    for (di, draft) in items(&document["drafts"]) {
        let Some(draft_id) = draft["id"].as_str() else {
            continue;
        };
        let request = &draft["request"];
        let req_id = str_or(request.get("id"), &format!("draft-{di}"));
        let req_name = str_or(request.get("name"), &req_id);
        scan.scope(
            request,
            &format!("/drafts/{di}/request"),
            &format!("draft:{draft_id}"),
            Some(SecretLocation::DraftRequestAuth {
                draft_id: draft_id.into(),
                request_id: req_id.clone(),
                request_name: req_name.clone(),
                auth_type: str_or(request.get("auth_type"), "Nenhuma"),
            }),
            |key| SecretLocation::DraftRequestVariable {
                draft_id: draft_id.into(),
                request_id: req_id.clone(),
                request_name: req_name.clone(),
                key: key.into(),
            },
        )?;
        let custom_headers = draft
            .as_object()
            .map(|fields| draft_rule_names(fields, collections, API_HEADER_RULE))
            .unwrap_or_default();
        scan.headers(
            request,
            &format!("/drafts/{di}/request"),
            &format!("draft:{draft_id}"),
            &custom_headers,
            |header| SecretLocation::DraftRequestHeader {
                draft_id: draft_id.into(),
                request_id: req_id.clone(),
                request_name: req_name.clone(),
                header: header.into(),
            },
        )?;
    }
    for (ei, environment) in items(&document["environments"]) {
        let env_id = str_or(environment.get("id"), &format!("env-{ei}"));
        let env_name = str_or(environment.get("name"), &env_id);
        scan.scope(
            environment,
            &format!("/environments/{ei}"),
            &format!("env:{env_id}"),
            None,
            |key| SecretLocation::EnvironmentVariable {
                environment_id: env_id.clone(),
                environment_name: env_name.clone(),
                key: key.into(),
            },
        )?;
    }
    Ok((scan.found, scan.already_migrated))
}

/// Indica a presença de `{{variável}}`, como o preparo do envio a reconhece.
fn contains_variable(text: &str) -> bool {
    let bytes = text.as_bytes();
    (0..bytes.len())
        .filter(|&start| bytes[start..].starts_with(b"{{"))
        .any(|start| {
            let rest = &text[start + 2..];
            rest.find(['{', '}'])
                .is_some_and(|end| end > 0 && rest[end..].starts_with("}}"))
        })
}

/// Troca só o valor da linha `index`, preservando nome, espaços e quebras de linha.
fn replace_header_value(text: &str, index: usize, reference: &str) -> String {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    if let Some(line) = lines.get_mut(index)
        && let Some((name, value)) = line.split_once(':')
    {
        let leading = &value[..value.len() - value.trim_start().len()];
        let trailing = &value[value.trim_end().len()..];
        *line = format!("{name}:{leading}{reference}{trailing}");
    }
    lines.join("\n")
}

fn items(value: &Value) -> impl Iterator<Item = (usize, &Value)> {
    value.as_array().into_iter().flatten().enumerate()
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
        legacy_backups.extend(numbered_backups(path));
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
        "3. Remova com segurança os arquivos `.v1.bak`, `.bak` e `.N.bak` se não precisar mais reverter, pois eles mantêm valores em texto claro.".to_owned(),
        "4. Se algum backup antigo tiver sido compartilhado ou copiado para fora da máquina, considere rotacionar os tokens envolvidos.".to_owned(),
    ];
    BackupGuidance {
        legacy_backups,
        summary,
        steps,
    }
}
