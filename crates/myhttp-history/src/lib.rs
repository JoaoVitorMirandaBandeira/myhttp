//! Histórico local de requisições, um arquivo JSON por workspace. Nada aqui envia requisições.
//! Os corpos das respostas, quando a opção está ligada, ficam em arquivos ao lado (`body`).

mod body;
mod entry;
mod file;

use std::io;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use myhttp_core::{Collection, Environment, Request};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use body::{BodyState, MAX_BODY_BYTES, MAX_TOTAL_BYTES, ResponseCopy, SavedResponse};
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
        self.record_with_response(execution, redactor, None, now)
    }

    /// Como `record`, e guarda o corpo da resposta se a opção estiver ligada. A opção é lida sob o
    /// bloqueio. Se o corpo não puder ser gravado, o envio é registrado mesmo assim, com `Failed`.
    pub fn record_with_response(
        &self,
        execution: Execution<'_>,
        redactor: &Redactor,
        response: Option<ResponseCopy>,
        now: SystemTime,
    ) -> Result<u64, HistoryError> {
        let mut entry = Entry::new(execution, redactor, millis(execution.sent_at))?;
        entry.recorded_at_ms = Some(millis(now));
        let prepared = response.map(|copy| body::prepare(copy, redactor));
        file::update(&self.path, |store, bodies| {
            let id = store.next_id();
            entry.body = match prepared {
                Some(prepared) if store.keep_responses => Some(match prepared {
                    Err(state) => state,
                    Ok(saved) => match body::write(bodies, id, &saved) {
                        Ok(()) => BodyState::Saved {
                            bytes: saved.body.len() as u64,
                        },
                        Err(_) => BodyState::Failed,
                    },
                }),
                _ => None,
            };
            let id = store.push(entry);
            store.prune(millis(now));
            id
        })
    }

    /// Se as respostas são guardadas. Desligar não apaga o que já foi guardado.
    pub fn keep_responses(&self) -> Result<bool, HistoryError> {
        Ok(file::load(&self.path)?.keep_responses)
    }

    pub fn set_keep_responses(&self, keep: bool) -> Result<(), HistoryError> {
        file::update(&self.path, |store, _| store.keep_responses = keep)
    }

    /// O corpo guardado de uma entrada. `None` se ela não tem corpo guardado, ou se o arquivo
    /// sumiu depois de a lista ser lida.
    pub fn saved_response(&self, id: u64) -> Result<Option<SavedResponse>, HistoryError> {
        let store = file::load(&self.path)?;
        let saved = store
            .entries
            .iter()
            .any(|entry| entry.id == id && matches!(entry.body, Some(BodyState::Saved { .. })));
        if !saved {
            return Ok(None);
        }
        let target = self
            .path
            .canonicalize()
            .unwrap_or_else(|_| self.path.clone());
        Ok(body::read(&body::dir_of(&target), id)?)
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
        file::update(&self.path, |store, _| {
            store.retention = retention;
            store.prune(millis(now));
        })
    }

    /// Apaga todas as entradas, com seus corpos, e mantém a retenção configurada.
    pub fn clear(&self) -> Result<(), HistoryError> {
        file::update(&self.path, |store, _| store.entries.clear())
    }

    pub fn remove_collection(
        &self,
        collection_id: &str,
        now: SystemTime,
    ) -> Result<(), HistoryError> {
        file::update(&self.path, |store, _| {
            store
                .entries
                .retain(|entry| entry.collection_id != collection_id);
            store.prune(millis(now));
        })
    }

    /// Apaga uma entrada e indica se ela existia.
    pub fn remove(&self, id: u64, now: SystemTime) -> Result<bool, HistoryError> {
        file::update(&self.path, |store, _| {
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
