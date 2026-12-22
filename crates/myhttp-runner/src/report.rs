//! Relatório sem corpos nem segredos.

use serde::Serialize;

use crate::mask::{Held, Masker};

/// Limite, em caracteres, do esperado e do recebido em cada mensagem.
const VALUE_CHARS: usize = 200;
const TEXT_CHARS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// O cancelamento interrompeu ou deixou de executar alguma etapa.
    pub cancelled: bool,
    pub iterations: Vec<IterationReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IterationReport {
    /// A partir de 1; corresponde à linha de dados de mesma posição.
    pub number: usize,
    pub steps: Vec<StepReport>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum StepStatus {
    /// Enviada, com todas as asserções e extrações atendidas.
    #[serde(rename = "enviado")]
    Sent,
    #[serde(rename = "falhou")]
    Failed,
    #[serde(rename = "nao_executado")]
    NotExecuted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepReport {
    pub request_id: String,
    pub name: String,
    pub status: StepStatus,
    /// Presente quando houve resposta, mesmo que a etapa tenha falhado.
    pub http_status: Option<u16>,
    pub latency_ms: Option<u64>,
    /// Falha de preparo ou de transporte.
    pub error: Option<String>,
    pub assertions: Vec<CheckReport>,
    pub extractions: Vec<CheckReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    pub passed: bool,
    pub message: String,
}

/// Verificação ainda não formatada.
pub(crate) struct Finding {
    pub(crate) passed: bool,
    pub(crate) label: String,
    pub(crate) expected: Option<Held>,
    pub(crate) received: Held,
}

impl Finding {
    fn finish(self, masker: &mut Masker) -> CheckReport {
        let label = masker.redact(&self.label);
        let received = masker.release(&self.received, VALUE_CHARS);
        let message = match &self.expected {
            Some(expected) => format!(
                "{label}: esperado {}; recebido {received}",
                masker.release(expected, VALUE_CHARS)
            ),
            None => format!("{label}: {received}"),
        };
        CheckReport {
            passed: self.passed,
            message,
        }
    }
}

pub(crate) struct StepRecord {
    pub(crate) request_id: String,
    pub(crate) name: String,
    pub(crate) status: StepStatus,
    pub(crate) http_status: Option<u16>,
    pub(crate) latency_ms: Option<u64>,
    pub(crate) error: Option<Held>,
    pub(crate) assertions: Vec<Finding>,
    pub(crate) extractions: Vec<Finding>,
}

impl StepRecord {
    pub(crate) fn finish(self, masker: &mut Masker) -> StepReport {
        StepReport {
            request_id: self.request_id,
            name: masker.redact(&self.name),
            status: self.status,
            http_status: self.http_status,
            latency_ms: self.latency_ms,
            error: self.error.map(|error| masker.release(&error, TEXT_CHARS)),
            assertions: self
                .assertions
                .into_iter()
                .map(|finding| finding.finish(masker))
                .collect(),
            extractions: self
                .extractions
                .into_iter()
                .map(|finding| finding.finish(masker))
                .collect(),
        }
    }
}
