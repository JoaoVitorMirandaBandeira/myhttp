use std::fmt;

use myhttp_core::{Collection, Request, Workspace, is_header_name};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::data::DataSet;
use crate::json_path;

/// Tudo o que será executado, para revisão antes de iniciar.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Plan {
    /// Requisições na ordem de envio.
    pub steps: Vec<Step>,
    /// ID do ambiente; vazio para nenhum. O ambiente ativo do workspace não é considerado.
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub on_error: ErrorPolicy,
    /// Dados são carregados de um arquivo local e não são serializados com o plano.
    #[serde(skip)]
    pub data: Option<DataSet>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorPolicy {
    /// A primeira falha encerra a execução inteira.
    #[default]
    #[serde(rename = "parar")]
    Stop,
    #[serde(rename = "continuar")]
    Continue,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assertions: Vec<Assertion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extractions: Vec<Extraction>,
}

impl fmt::Debug for Step {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Os valores esperados podem conter credenciais.
        formatter
            .debug_struct("Step")
            .field("request_id", &self.request_id)
            .field("assertion_count", &self.assertions.len())
            .field("extractions", &self.extractions)
            .finish()
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Assertion {
    Status {
        expected: u16,
    },
    /// Faixa com os dois extremos incluídos.
    StatusRange {
        min: u16,
        max: u16,
    },
    HeaderExists {
        name: String,
    },
    HeaderEquals {
        name: String,
        value: String,
    },
    HeaderContains {
        name: String,
        value: String,
    },
    JsonExists {
        path: String,
    },
    JsonEquals {
        path: String,
        value: Value,
    },
    /// Trecho de um texto, item de uma lista ou campos de um objeto.
    JsonContains {
        path: String,
        value: Value,
    },
    MaxLatency {
        ms: u64,
    },
}

/// Guarda um valor da resposta numa variável das etapas seguintes da mesma iteração.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extraction {
    pub variable: String,
    pub source: Source,
    #[serde(default)]
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Source {
    Json {
        path: String,
    },
    /// Primeiro valor do cabeçalho.
    Header {
        name: String,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PlanError {
    #[error("O plano não tem nenhuma requisição.")]
    Empty,
    #[error("Etapa {step}: requisição não encontrada.")]
    RequestNotFound { step: usize },
    #[error("Etapa {step}: o ID identifica mais de uma requisição.")]
    AmbiguousRequest { step: usize },
    #[error("O ambiente do plano não foi encontrado.")]
    EnvironmentNotFound,
    #[error("Etapa {step}: caminho JSON inválido. Use algo como $.itens[0].id.")]
    Path { step: usize },
    #[error("Etapa {step}: nome de cabeçalho inválido.")]
    Header { step: usize },
    #[error("Etapa {step}: a faixa de status está invertida.")]
    StatusRange { step: usize },
    #[error("Etapa {step}: nome de variável inválido na extração.")]
    Variable { step: usize },
}

/// Etapa validada, com um workspace reduzido ao que o preparo dela precisa.
pub(crate) struct Compiled<'a> {
    pub(crate) step: &'a Step,
    pub(crate) workspace: Workspace,
}

impl Compiled<'_> {
    pub(crate) fn request(&self) -> &Request {
        &self.workspace.collections[0].requests[0]
    }
}

pub(crate) fn compile<'a>(
    plan: &'a Plan,
    workspace: &Workspace,
) -> Result<Vec<Compiled<'a>>, PlanError> {
    if plan.steps.is_empty() {
        return Err(PlanError::Empty);
    }
    let environments = if plan.environment.is_empty() {
        Vec::new()
    } else {
        let environment = workspace
            .environments
            .iter()
            .find(|environment| environment.id == plan.environment)
            .ok_or(PlanError::EnvironmentNotFound)?;
        vec![environment.clone()]
    };
    plan.steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let number = index + 1;
            validate(step, number)?;
            let mut matches = workspace.collections.iter().flat_map(|collection| {
                collection
                    .requests
                    .iter()
                    .filter(|request| request.id == step.request_id)
                    .map(move |request| (collection, request))
            });
            let (collection, request) = matches
                .next()
                .ok_or(PlanError::RequestNotFound { step: number })?;
            if matches.next().is_some() {
                return Err(PlanError::AmbiguousRequest { step: number });
            }
            let collection = Collection {
                id: collection.id.clone(),
                name: collection.name.clone(),
                folders: collection.folders.clone(),
                requests: vec![request.clone()],
                variables: collection.variables.clone(),
                auth_type: collection.auth_type,
                auth_name: collection.auth_name.clone(),
                auth_value: collection.auth_value.clone(),
                extra: Default::default(),
            };
            Ok(Compiled {
                step,
                workspace: Workspace {
                    collections: vec![collection],
                    environments: environments.clone(),
                    active_environment: plan.environment.clone(),
                    extra: Default::default(),
                },
            })
        })
        .collect()
}

fn validate(step: &Step, number: usize) -> Result<(), PlanError> {
    let path = |path: &str| {
        json_path::parse(path)
            .map(drop)
            .ok_or(PlanError::Path { step: number })
    };
    let header = |name: &str| {
        if is_header_name(name) {
            Ok(())
        } else {
            Err(PlanError::Header { step: number })
        }
    };
    for assertion in &step.assertions {
        match assertion {
            Assertion::StatusRange { min, max } if min > max => {
                return Err(PlanError::StatusRange { step: number });
            }
            Assertion::HeaderExists { name }
            | Assertion::HeaderEquals { name, .. }
            | Assertion::HeaderContains { name, .. } => header(name)?,
            Assertion::JsonExists { path: target }
            | Assertion::JsonEquals { path: target, .. }
            | Assertion::JsonContains { path: target, .. } => path(target)?,
            Assertion::Status { .. }
            | Assertion::StatusRange { .. }
            | Assertion::MaxLatency { .. } => {}
        }
    }
    for extraction in &step.extractions {
        let name = &extraction.variable;
        if name.is_empty() || name.trim() != name || name.contains(['{', '}']) {
            return Err(PlanError::Variable { step: number });
        }
        match &extraction.source {
            Source::Json { path: target } => path(target)?,
            Source::Header { name } => header(name)?,
        }
    }
    Ok(())
}
