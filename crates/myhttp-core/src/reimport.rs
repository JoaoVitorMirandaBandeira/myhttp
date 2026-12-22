//! Revisão de uma importação contra um workspace que já existe.

use std::collections::BTreeSet;

use thiserror::Error;

use crate::import::ImportedItem;
use crate::organize::is_same_or_descendant;
use crate::workspace::{Collection, Request, Workspace, new_id};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Duplicate {
    /// ID da requisição ou do ambiente na importação.
    pub imported_id: String,
    /// ID da requisição ou do ambiente no workspace.
    pub existing_id: String,
    /// Coleção da requisição existente; ausente para ambientes.
    pub collection_id: Option<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ReimportError {
    #[error("A seleção contém um item que não está na importação.")]
    UnknownSelection,
}

impl Workspace {
    /// Lista possíveis duplicatas sem alterar nada. Requisições coincidem por método, URL,
    /// pasta e nome, em qualquer coleção; ambientes, pelo nome.
    pub fn find_duplicates(&self, imported: &ImportedItem) -> Vec<Duplicate> {
        match imported {
            ImportedItem::Collection(collection) => collection
                .requests
                .iter()
                .flat_map(|new| {
                    self.collections.iter().flat_map(move |existing| {
                        existing
                            .requests
                            .iter()
                            .filter(move |old| same_request(old, new))
                            .map(move |old| Duplicate {
                                imported_id: new.id.clone(),
                                existing_id: old.id.clone(),
                                collection_id: Some(existing.id.clone()),
                            })
                    })
                })
                .collect(),
            ImportedItem::Environment(environment) => self
                .environments
                .iter()
                .filter(|old| old.name == environment.name)
                .map(|old| Duplicate {
                    imported_id: environment.id.clone(),
                    existing_id: old.id.clone(),
                    collection_id: None,
                })
                .collect(),
        }
    }

    /// Acrescenta só os itens escolhidos (IDs de requisições ou do ambiente importados), com
    /// IDs novos. Requisições vão para uma coleção nova, com a autenticação e as variáveis
    /// importadas, apenas com as pastas que as contêm. O ambiente ativo não muda.
    /// Devolve o ID da coleção ou do ambiente criado, ou `None` se nada foi escolhido.
    pub fn apply_import(
        &mut self,
        imported: &ImportedItem,
        selected: &BTreeSet<String>,
    ) -> Result<Option<String>, ReimportError> {
        let available: BTreeSet<&str> = match imported {
            ImportedItem::Collection(collection) => collection
                .requests
                .iter()
                .map(|request| request.id.as_str())
                .collect(),
            ImportedItem::Environment(environment) => BTreeSet::from([environment.id.as_str()]),
        };
        if selected.iter().any(|id| !available.contains(id.as_str())) {
            return Err(ReimportError::UnknownSelection);
        }
        if selected.is_empty() {
            return Ok(None);
        }

        let id = new_id();
        match imported {
            ImportedItem::Collection(collection) => {
                let mut copy: Collection = collection.clone();
                copy.id.clone_from(&id);
                copy.requests
                    .retain(|request| selected.contains(&request.id));
                copy.folders.retain(|folder| {
                    copy.requests
                        .iter()
                        .any(|request| is_same_or_descendant(&request.folder, &folder.path))
                });
                for folder in &mut copy.folders {
                    folder.id = new_id();
                }
                for request in &mut copy.requests {
                    request.id = new_id();
                }
                self.collections.push(copy);
            }
            ImportedItem::Environment(environment) => {
                let mut copy = environment.clone();
                copy.id.clone_from(&id);
                self.environments.push(copy);
            }
        }
        Ok(Some(id))
    }
}

fn same_request(old: &Request, new: &Request) -> bool {
    old.method.trim().eq_ignore_ascii_case(new.method.trim())
        && old.url == new.url
        && old.folder == new.folder
        && old.name == new.name
}
