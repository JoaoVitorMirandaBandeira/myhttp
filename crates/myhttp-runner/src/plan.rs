use std::fmt;

use myhttp_core::{Collection, Request, Workspace, is_header_name, json_path};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::data::DataSet;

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

/// Mesmo separador de pastas do núcleo e da janela.
const FOLDER_SEP: &str = " / ";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PlanError {
    #[error("O plano não tem nenhuma requisição.")]
    Empty,
    #[error("Coleção não encontrada.")]
    CollectionNotFound,
    #[error("Pasta não encontrada na coleção.")]
    FolderNotFound,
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

impl Plan {
    /// Plano com as requisições de uma coleção, ou de uma pasta dela e das subpastas, na ordem da
    /// árvore da janela: em cada pasta, as subpastas primeiro e depois as requisições. Pasta vazia
    /// é a coleção inteira. Não põe ambiente nem dados; quem chama acrescenta.
    pub fn from_folder(
        workspace: &Workspace,
        collection_id: &str,
        folder: &str,
    ) -> Result<Self, PlanError> {
        let collection = workspace
            .collections
            .iter()
            .find(|collection| collection.id == collection_id)
            .ok_or(PlanError::CollectionNotFound)?;
        // Como a janela monta a árvore: a coleção isolada, com as pastas declaradas primeiro e
        // depois as implícitas, e em seguida as requisições em cada pasta.
        let alone = Workspace {
            collections: vec![collection.clone()],
            ..Workspace::default()
        };
        let folders = alone
            .list_folders(&collection.id)
            .map_err(|_| PlanError::CollectionNotFound)?;
        let mut root = Node::new(String::new());
        for listed in &folders {
            root.folder(&listed.path);
        }
        for request in &collection.requests {
            root.folder(&request.folder).requests.push(request);
        }
        let node = root.find(folder).ok_or(PlanError::FolderNotFound)?;
        let steps: Vec<Step> = node
            .requests()
            .into_iter()
            .map(|request| Step {
                request_id: request.id.clone(),
                ..Step::default()
            })
            .collect();
        if steps.is_empty() {
            return Err(PlanError::Empty);
        }
        Ok(Self {
            steps,
            ..Self::default()
        })
    }
}

/// Pasta da árvore, com o caminho completo e as requisições que estão nela.
struct Node<'a> {
    path: String,
    folders: Vec<Node<'a>>,
    requests: Vec<&'a Request>,
}

impl<'a> Node<'a> {
    fn new(path: String) -> Self {
        Self {
            path,
            folders: Vec::new(),
            requests: Vec::new(),
        }
    }

    /// Devolve a pasta do caminho, criando as que faltarem.
    fn folder(&mut self, path: &str) -> &mut Self {
        let mut node = self;
        for name in path.split(FOLDER_SEP).filter(|name| !name.is_empty()) {
            let child = if node.path.is_empty() {
                name.to_owned()
            } else {
                format!("{}{FOLDER_SEP}{name}", node.path)
            };
            let index = match node.folders.iter().position(|folder| folder.path == child) {
                Some(index) => index,
                None => {
                    node.folders.push(Node::new(child));
                    node.folders.len() - 1
                }
            };
            node = &mut node.folders[index];
        }
        node
    }

    fn find(&self, path: &str) -> Option<&Self> {
        if self.path == path {
            return Some(self);
        }
        self.folders.iter().find_map(|folder| folder.find(path))
    }

    /// Requisições da pasta e das subpastas: as das subpastas primeiro, como na janela.
    fn requests(&self) -> Vec<&'a Request> {
        let mut found: Vec<&'a Request> = self.folders.iter().flat_map(Node::requests).collect();
        found.extend(self.requests.iter().copied());
        found
    }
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
                headers: collection.headers.clone(),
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
