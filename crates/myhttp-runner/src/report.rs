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
    /// Enviada, com todas as asserções, extrações e testes atendidos.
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
    /// Falha de preparo, de envio ou de aplicação do que o script de antes mudou.
    pub error: Option<String>,
    pub assertions: Vec<CheckReport>,
    pub extractions: Vec<CheckReport>,
    /// Script de antes do envio, quando a requisição tem um e ele não estava em branco.
    pub script_before: Option<ScriptReport>,
    /// Script de depois da resposta, quando houve resposta e a requisição tem um.
    pub script_after: Option<ScriptReport>,
}

impl StepReport {
    /// Falha de preparo, de envio ou de script antes do envio: a requisição não saiu.
    pub fn is_error(&self) -> bool {
        self.status == StepStatus::Failed
            && (self.error.is_some()
                || self
                    .script_before
                    .as_ref()
                    .is_some_and(|script| script.error.is_some()))
    }

    /// Motivos da falha, em texto, sem valores que não estejam mascarados.
    pub fn failure_messages(&self) -> Vec<String> {
        let mut messages: Vec<String> = self.error.iter().cloned().collect();
        messages.extend(
            self.assertions
                .iter()
                .chain(&self.extractions)
                .filter(|check| !check.passed)
                .map(|check| check.message.clone()),
        );
        for script in [&self.script_before, &self.script_after]
            .into_iter()
            .flatten()
        {
            messages.extend(script.error.iter().cloned());
            messages.extend(
                script
                    .tests
                    .iter()
                    .filter(|test| !test.passed)
                    .map(|test| format!("teste não atendido: {}", test.name)),
            );
            if script.tests_truncated {
                messages.push("Testes além do limite do script não foram registrados.".into());
            }
        }
        messages
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    pub passed: bool,
    pub message: String,
}

/// O que um script deixou numa fase. Textos mascarados, como os demais do relatório.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScriptReport {
    /// Erro do script, com a linha quando o motor sabe onde ela está.
    pub error: Option<String>,
    pub tests: Vec<TestReport>,
    pub tests_truncated: bool,
    pub logs: Vec<String>,
    pub logs_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestReport {
    pub name: String,
    pub passed: bool,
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

/// Resultado de um script ainda sem máscara final. Os textos já passaram pelo mascarador.
#[derive(Default)]
pub(crate) struct ScriptRecord {
    pub(crate) error: Option<Held>,
    /// Nome mascarado e se passou.
    pub(crate) tests: Vec<(Held, bool)>,
    pub(crate) tests_truncated: bool,
    pub(crate) logs: Vec<Held>,
    pub(crate) logs_truncated: bool,
}

impl ScriptRecord {
    /// Sem erro, sem teste que falhou e sem testes perdidos pelo limite.
    pub(crate) fn passed(&self) -> bool {
        self.error.is_none() && !self.tests_truncated && self.tests.iter().all(|(_, ok)| *ok)
    }

    fn finish(self, masker: &mut Masker) -> ScriptReport {
        let error = self.error.map(|error| masker.release(&error, TEXT_CHARS));
        let tests = self
            .tests
            .into_iter()
            .map(|(name, passed)| TestReport {
                name: masker.release(&name, TEXT_CHARS),
                passed,
            })
            .collect();
        let logs = self
            .logs
            .into_iter()
            .map(|line| masker.release(&line, TEXT_CHARS))
            .collect();
        ScriptReport {
            error,
            tests,
            tests_truncated: self.tests_truncated,
            logs,
            logs_truncated: self.logs_truncated,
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
    pub(crate) script_before: Option<ScriptRecord>,
    pub(crate) script_after: Option<ScriptRecord>,
}

impl StepRecord {
    /// Testes que passaram e testes no total, somando as duas fases.
    pub(crate) fn tests(&self) -> (usize, usize) {
        self.script_before
            .iter()
            .chain(&self.script_after)
            .flat_map(|script| script.tests.iter())
            .fold((0, 0), |(passed, total), (_, ok)| {
                (passed + usize::from(*ok), total + 1)
            })
    }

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
            script_before: self.script_before.map(|script| script.finish(masker)),
            script_after: self.script_after.map(|script| script.finish(masker)),
        }
    }
}
