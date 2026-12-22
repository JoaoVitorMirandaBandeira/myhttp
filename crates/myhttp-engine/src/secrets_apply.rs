//! `secrets plan` e `secrets apply`: revisão e gravação da migração de credenciais.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::Path;

use myhttp_secrets::{
    MigrationOutcome, MigrationPlan, SecretError, SecretStore, VaultStatus,
    apply_workspace_migration, plan_workspace_migration,
};

use crate::one_line;

const UNCHANGED: &str = "O workspace não foi alterado.";

pub fn read_plan(path: &Path) -> Result<MigrationPlan, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    plan_workspace_migration(&bytes, Some(path)).map_err(|error| error.to_string())
}

pub fn print_plan(plan: &MigrationPlan, out: &mut impl Write) -> io::Result<()> {
    writeln!(
        out,
        "{} credencial(is) para revisar, {} já migrada(s).",
        plan.candidates.len(),
        plan.already_migrated
    )?;
    for candidate in &plan.candidates {
        writeln!(
            out,
            "- {} -> {} ({})",
            one_line(&candidate.id),
            candidate.suggested_ref,
            candidate.masked_preview
        )?;
    }
    writeln!(out, "{}", plan.backup_guidance.summary)
}

/// Aplica os itens de `ids`, ou todos com `all`. Sem nenhum dos dois, só mostra o plano.
///
/// O cofre só é aberto quando há algo aprovado para gravar.
pub fn apply(
    path: &Path,
    ids: &BTreeSet<String>,
    all: bool,
    open_store: impl FnOnce() -> Result<Box<dyn SecretStore>, SecretError>,
    out: &mut impl Write,
) -> Result<(), String> {
    let output_error = |error: io::Error| format!("Falha ao escrever a saída: {error}");
    let plan = read_plan(path)?;
    if ids.is_empty() && !all {
        print_plan(&plan, out).map_err(output_error)?;
        return writeln!(
            out,
            "Nada foi gravado. Para aplicar, use `secrets apply <ID>...` ou `secrets apply --all`.\n\
             Feche o aplicativo antes."
        )
        .map_err(output_error);
    }

    let known: BTreeSet<&str> = plan
        .candidates
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    let unknown: Vec<String> = ids
        .iter()
        .filter(|id| !known.contains(id.as_str()))
        .map(|id| format!("`{}`", one_line(id)))
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "ID(s) fora do plano: {}. Nada foi gravado; confira com `secrets plan`.",
            unknown.join(", ")
        ));
    }
    if known.is_empty() {
        return writeln!(out, "Nenhuma credencial em texto claro para migrar.")
            .map_err(output_error);
    }

    let store = open_store().map_err(|error| format!("{error} {UNCHANGED}"))?;
    match store.status() {
        VaultStatus::Available { .. } => {}
        VaultStatus::Locked {
            message,
            action_hint,
        } => return Err(format!("{message} {action_hint} {UNCHANGED}")),
        VaultStatus::Unavailable {
            reason,
            action_hint,
        } => return Err(format!("{reason} {action_hint} {UNCHANGED}")),
    }
    let outcome = apply_workspace_migration(path, (!all).then_some(ids), store.as_ref()).map_err(
        |error| match error {
            // Em `WorkspaceChanged`, outro processo alterou o arquivo antes da troca.
            SecretError::WorkspaceChanged => error.to_string(),
            _ => format!("{error} {UNCHANGED}"),
        },
    )?;
    print_outcome(&outcome, out)
}

/// Mostra o resultado. Se a sincronização falhou depois da troca, o relatório com o backup sai
/// antes, e o erro avisa que a migração foi aplicada.
fn print_outcome(outcome: &MigrationOutcome, out: &mut impl Write) -> Result<(), String> {
    let output_error = |error: io::Error| format!("Falha ao escrever a saída: {error}");
    // Com backup, o arquivo já foi trocado: uma falha de escrita não desfaz a migração.
    let applied = |error: io::Error| match &outcome.backup {
        Some(backup) => format!(
            "Falha ao escrever a saída: {error}. A migração já foi aplicada e o workspace foi alterado. Backup do arquivo anterior, com os valores em claro: {}. Confira com `secrets plan`.",
            one_line(&backup.display().to_string())
        ),
        None => output_error(error),
    };
    writeln!(
        out,
        "{} credencial(is) gravada(s) no cofre e trocada(s) por referências; {} mantida(s) em texto claro.",
        outcome.migrated_count, outcome.skipped_count
    )
    .map_err(applied)?;
    if let Some(backup) = &outcome.backup {
        let mut report = || -> io::Result<()> {
            writeln!(
                out,
                "Backup do arquivo anterior, com os valores em claro: {}",
                one_line(&backup.display().to_string())
            )?;
            let older: Vec<_> = outcome
                .backup_guidance
                .legacy_backups
                .iter()
                .filter(|path| *path != backup)
                .collect();
            if !older.is_empty() {
                writeln!(
                    out,
                    "Backups antigos, que também podem ter valores em claro:"
                )?;
                for path in older {
                    writeln!(out, "- {}", one_line(&path.display().to_string()))?;
                }
            }
            writeln!(
                out,
                "Próximos passos:\n\
                 1. Valide as requisições principais com `check` e `send`, ou pela janela em HTTP real.\n\
                 2. Depois, apague os backups acima e as cópias deles em outros lugares (sincronização, backup do sistema).\n\
                 3. Se algum foi compartilhado ou saiu desta máquina, troque (rotacione) os tokens."
            )
        };
        report().map_err(applied)?;
    }
    match &outcome.sync_error {
        Some(error) => Err(format!(
            "A migração foi aplicada, mas a sincronização do diretório falhou: {error}. Confira o backup acima."
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use myhttp_secrets::{BackupGuidance, MemorySecretStore, UnavailableStore};

    use super::*;

    const TOKEN: &str = "sintetico-token-do-ambiente";
    const AUTH: &str = "sintetico-autenticacao-da-requisicao";

    #[test]
    fn sync_failure_after_the_swap_keeps_the_backup_and_says_it_was_applied() {
        let outcome = MigrationOutcome {
            migrated_count: 1,
            skipped_count: 0,
            backup: Some(PathBuf::from("/tmp/workspace.json.bak")),
            backup_guidance: BackupGuidance {
                legacy_backups: Vec::new(),
                summary: String::new(),
                steps: Vec::new(),
            },
            sync_error: Some("Erro de entrada e saída (os error 5)".into()),
        };
        let mut out = Vec::new();
        let error = print_outcome(&outcome, &mut out).unwrap_err();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("/tmp/workspace.json.bak"), "{out}");
        assert!(
            error.contains("foi aplicada") && error.contains("backup acima"),
            "{error}"
        );
        assert!(!error.contains(UNCHANGED), "{error}");
    }

    fn workspace() -> (tempfile::TempDir, PathBuf, Vec<u8>) {
        let directory = tempfile::tempdir().unwrap();
        // Caminho canônico, como o que o backup usa.
        let path = directory
            .path()
            .canonicalize()
            .unwrap()
            .join("workspace.json");
        let bytes = serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "environments": [{"id": "dev", "variables": {"token": TOKEN}}],
            "collections": [{"id": "c", "requests": [
                {"id": "r", "auth_type": "Bearer", "auth_value": AUTH}
            ]}]
        }))
        .unwrap();
        std::fs::write(&path, &bytes).unwrap();
        (directory, path, bytes)
    }

    fn run(
        path: &Path,
        ids: &[&str],
        all: bool,
        store: impl SecretStore + 'static,
    ) -> (Result<(), String>, String) {
        let ids = ids.iter().map(|id| (*id).to_owned()).collect();
        let mut out = Vec::new();
        let result = apply(path, &ids, all, || Ok(Box::new(store)), &mut out);
        let out = String::from_utf8(out).unwrap();
        let text = format!("{out}{}", result.as_ref().err().map_or("", String::as_str));
        assert!(!text.contains(TOKEN) && !text.contains(AUTH), "{text}");
        (result, out)
    }

    fn files(path: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != "workspace.json.lock")
            .collect();
        names.sort();
        names
    }

    #[test]
    fn without_approval_shows_the_plan_and_never_opens_the_vault() {
        let (_directory, path, bytes) = workspace();
        let mut out = Vec::new();
        apply(
            &path,
            &BTreeSet::new(),
            false,
            || panic!("o cofre não deveria ser aberto"),
            &mut out,
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("env:dev:token") && out.contains("req:r:auth"));
        assert!(out.contains("Nada foi gravado"));
        assert!(!out.contains(TOKEN) && !out.contains(AUTH));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(files(&path), ["workspace.json"]);
    }

    #[test]
    fn unknown_id_writes_nothing_even_with_valid_ones() {
        let (_directory, path, bytes) = workspace();
        let (result, _) = run(
            &path,
            &["req:r:auth", "req:x:auth"],
            false,
            MemorySecretStore::new(),
        );
        let error = result.unwrap_err();
        assert!(error.contains("`req:x:auth`") && !error.contains("`req:r:auth`"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(files(&path), ["workspace.json"]);
    }

    #[test]
    fn unavailable_vault_fails_and_leaves_the_workspace_intact() {
        for store in [
            UnavailableStore::locked(),
            UnavailableStore::unavailable("Sem Secret Service."),
        ] {
            let (_directory, path, bytes) = workspace();
            let (result, out) = run(&path, &[], true, store);
            let error = result.unwrap_err();
            assert!(error.contains(UNCHANGED), "{error}");
            assert!(error.contains("credenciais temporárias"), "{error}");
            assert!(out.is_empty());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert_eq!(files(&path), ["workspace.json"]);
        }
    }

    #[test]
    fn applies_approved_ids_then_the_rest_keeping_every_backup() {
        let (_directory, path, bytes) = workspace();
        let (result, out) = run(&path, &["req:r:auth"], false, MemorySecretStore::new());
        result.unwrap();
        assert!(out.contains("1 credencial(is) gravada(s)"), "{out}");
        assert!(out.contains("1 mantida(s)"), "{out}");
        assert!(out.contains("workspace.json.bak"), "{out}");
        assert!(out.contains("rotacione"), "{out}");
        let partial = std::fs::read(&path).unwrap();
        let text = String::from_utf8(partial.clone()).unwrap();
        assert!(text.contains(TOKEN) && !text.contains(AUTH));
        assert!(text.contains("myhttp-secret://keyring/"));
        let first = path.with_file_name("workspace.json.bak");
        assert_eq!(std::fs::read(&first).unwrap(), bytes);
        assert_eq!(
            std::fs::metadata(&first).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let (result, out) = run(&path, &[], true, MemorySecretStore::new());
        result.unwrap();
        assert!(out.contains("Backups antigos"), "{out}");
        assert!(!std::fs::read_to_string(&path).unwrap().contains(TOKEN));
        assert_eq!(std::fs::read(&first).unwrap(), bytes);
        let second = path.with_file_name("workspace.json.2.bak");
        assert_eq!(std::fs::read(second).unwrap(), partial);

        // O numerado continua sendo apontado depois que o primeiro é apagado.
        std::fs::remove_file(first).unwrap();
        let plan = read_plan(&path).unwrap();
        assert_eq!(
            plan.backup_guidance.legacy_backups,
            [path.with_file_name("workspace.json.2.bak")]
        );

        // Sem nada a migrar, o cofre não é aberto e nenhum arquivo é criado.
        let mut out = Vec::new();
        apply(
            &path,
            &BTreeSet::new(),
            true,
            || panic!("o cofre não deveria ser aberto"),
            &mut out,
        )
        .unwrap();
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains("Nenhuma credencial")
        );
        assert_eq!(files(&path), ["workspace.json", "workspace.json.2.bak"]);
    }

    /// Saída que se comporta como pipe fechado no texto `refused` e aceita o resto.
    struct Refusing {
        refused: &'static str,
    }

    impl Write for Refusing {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if std::str::from_utf8(bytes).is_ok_and(|text| text.contains(self.refused)) {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe fechado"));
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn write_failure_after_the_swap_says_the_migration_was_applied() {
        // Uma falha no resumo e uma no relatório do backup, depois de o arquivo já ter mudado.
        for refused in ["credencial(is) gravada(s)", "Backup do arquivo"] {
            let (_directory, path, bytes) = workspace();
            let ids = BTreeSet::from(["req:r:auth".to_owned()]);
            let error = apply(
                &path,
                &ids,
                false,
                || Ok(Box::new(MemorySecretStore::new())),
                &mut Refusing { refused },
            )
            .unwrap_err();
            assert!(error.contains("já foi aplicada"), "{error}");
            assert!(error.contains("workspace.json.bak"), "{error}");
            assert!(error.contains("secrets plan"), "{error}");
            assert!(!error.contains(TOKEN) && !error.contains(AUTH), "{error}");
            assert_ne!(std::fs::read(&path).unwrap(), bytes);
        }
    }
}
