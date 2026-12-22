//! Histórico local de requisições, um arquivo JSON por workspace. Nada aqui envia requisições.

mod entry;
mod file;

use std::io;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use myhttp_core::{Collection, Environment, Request};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use entry::Entry;
/// Quem grava precisa montar o redator de [`History::record`].
pub use myhttp_secrets::Redactor;
pub use myhttp_transport::{ErrorKind, HttpVersion};

#[derive(Debug, Error)]
pub enum HistoryError {
    #[error("Falha de E/S no histórico: {0}")]
    Io(#[from] io::Error),
    #[error("O arquivo de histórico está corrompido e não foi alterado: {}", .0.display())]
    Corrupted(PathBuf),
    #[error("Versão do histórico incompatível: {0}. Versão aceita: 1.")]
    Version(u64),
    #[error("Não foi possível preparar os dados do histórico.")]
    Encode,
}

/// Limites aplicados a cada gravação. Ficam salvos no próprio arquivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retention {
    pub max_entries: usize,
    /// Uma entrada com exatamente essa idade ainda é mantida.
    pub max_age: Duration,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            max_entries: 500,
            max_age: Duration::from_secs(30 * 24 * 60 * 60),
        }
    }
}

/// Desfecho de um envio. A falha é só a categoria: mensagens poderiam carregar dados sensíveis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Response {
        status: u16,
        version: HttpVersion,
        size: u64,
    },
    Failure(ErrorKind),
}

/// Um envio a registrar.
#[derive(Clone, Copy)]
pub struct Execution<'a> {
    /// Coleção da requisição: as regras de API key dela e das pastas orientam a limpeza.
    pub collection: &'a Collection,
    /// A requisição como está no workspace, com `{{variaveis}}`.
    pub request: &'a Request,
    /// O ambiente ativo no envio, onde costumam estar os tokens em texto claro.
    pub environment: Option<&'a Environment>,
    /// A URL efetivamente enviada.
    pub url: &'a str,
    /// Momento do envio, que fica na entrada.
    pub sent_at: SystemTime,
    pub outcome: Outcome,
    pub duration: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorFilter {
    Any,
    Kind(ErrorKind),
}

/// Os critérios preenchidos precisam valer todos.
#[derive(Debug, Default, Clone)]
pub struct Filter {
    pub collection_id: Option<String>,
    /// Sem diferenciar maiúsculas de minúsculas.
    pub method: Option<String>,
    /// Um código só é a faixa `404..=404`.
    pub status: Option<RangeInclusive<u16>>,
    pub error: Option<ErrorFilter>,
}

impl Filter {
    fn matches(&self, entry: &Entry) -> bool {
        self.collection_id
            .as_ref()
            .is_none_or(|id| *id == entry.collection_id)
            && self
                .method
                .as_ref()
                .is_none_or(|method| method.trim().eq_ignore_ascii_case(&entry.method))
            && self
                .status
                .as_ref()
                .is_none_or(|range| entry.status.is_some_and(|status| range.contains(&status)))
            && self.error.is_none_or(|filter| match filter {
                ErrorFilter::Any => entry.error.is_some(),
                ErrorFilter::Kind(kind) => entry.error.as_deref() == Some(kind.as_str()),
            })
    }
}

/// Histórico guardado em `path`, que deve ser um arquivo próprio, separado do workspace.
#[derive(Debug, Clone)]
pub struct History {
    path: PathBuf,
}

impl History {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Registra um envio e devolve o ID da entrada. `now` é o momento do registro, do qual a
    /// retenção conta a idade e a ordem de descarte. O `redactor` deve conhecer os segredos
    /// resolvidos para o envio.
    pub fn record(
        &self,
        execution: Execution<'_>,
        redactor: &Redactor,
        now: SystemTime,
    ) -> Result<u64, HistoryError> {
        let mut entry = Entry::new(execution, redactor, millis(execution.sent_at))?;
        entry.recorded_at_ms = Some(millis(now));
        file::update(&self.path, |store| {
            let id = store.push(entry);
            store.prune(millis(now));
            id
        })
    }

    /// Entradas que atendem ao filtro, da mais recente para a mais antiga.
    pub fn list(&self, filter: &Filter) -> Result<Vec<Entry>, HistoryError> {
        let mut entries = file::load(&self.path)?.entries;
        entries.retain(|entry| filter.matches(entry));
        entries.sort_by_key(|entry| std::cmp::Reverse((entry.at_ms, entry.id)));
        Ok(entries)
    }

    pub fn retention(&self) -> Result<Retention, HistoryError> {
        Ok(file::load(&self.path)?.retention)
    }

    pub fn set_retention(&self, retention: Retention, now: SystemTime) -> Result<(), HistoryError> {
        file::update(&self.path, |store| {
            store.retention = retention;
            store.prune(millis(now));
        })
    }

    /// Apaga todas as entradas e mantém a retenção configurada.
    pub fn clear(&self) -> Result<(), HistoryError> {
        file::update(&self.path, |store| store.entries.clear())
    }

    pub fn remove_collection(
        &self,
        collection_id: &str,
        now: SystemTime,
    ) -> Result<(), HistoryError> {
        file::update(&self.path, |store| {
            store
                .entries
                .retain(|entry| entry.collection_id != collection_id);
            store.prune(millis(now));
        })
    }

    /// Apaga uma entrada e indica se ela existia.
    pub fn remove(&self, id: u64, now: SystemTime) -> Result<bool, HistoryError> {
        file::update(&self.path, |store| {
            let before = store.entries.len();
            store.entries.retain(|entry| entry.id != id);
            let removed = store.entries.len() != before;
            store.prune(millis(now));
            removed
        })
    }
}

fn millis(time: SystemTime) -> u64 {
    let elapsed = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}
