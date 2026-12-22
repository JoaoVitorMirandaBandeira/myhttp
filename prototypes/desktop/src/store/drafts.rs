//! Edições ainda não salvas: guardadas em `drafts` do próprio arquivo, recuperadas ao
//! reabrir e descartadas ao salvar.

use myhttp_core::{Draft, OrganizeError, Request, Workspace};

use super::{Active, AuthChoice, Form, Store, apply_form, fresh_id, new_request, preserved_auth};

/// O que uma aba de requisição tem na tela.
#[derive(Clone, Debug)]
pub struct Edit {
    pub draft_id: String,
    /// Posição no arquivo; ausente até o primeiro salvamento.
    pub slot: Option<(usize, usize)>,
    /// ID que uma requisição ainda não salva terá.
    pub request_id: String,
    /// Coleção de destino de uma requisição não salva; sem ela, a primeira.
    pub collection_id: Option<String>,
    /// Requisição do rascunho recuperado, sobre a qual o formulário foi montado.
    pub base: Option<Request>,
    pub form: Form,
}

/// Rascunho do arquivo pronto para voltar a ser uma aba.
#[derive(Clone, Debug)]
pub struct Recovered {
    pub draft_id: String,
    pub slot: Option<(usize, usize)>,
    pub collection_id: Option<String>,
    pub request: Request,
}

/// O que aconteceu com a edição de uma aba.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftState {
    Stored,
    /// Igual ao que está salvo: não há o que guardar.
    Clean,
    /// Não pode ser representada no arquivo; o rascunho anterior, se houver, fica.
    Blocked(String),
}

fn saved_request(workspace: &Workspace, slot: (usize, usize)) -> Result<&Request, String> {
    workspace
        .collections
        .get(slot.0)
        .and_then(|collection| collection.requests.get(slot.1))
        .ok_or_else(|| "Requisição não encontrada.".to_owned())
}

fn id_count(workspace: &Workspace, id: &str) -> usize {
    workspace
        .collections
        .iter()
        .flat_map(|collection| &collection.requests)
        .filter(|request| request.id == id)
        .count()
}

/// A requisição que a aba gravaria.
fn edited(workspace: &Workspace, edit: &Edit) -> Result<Request, String> {
    let saved = edit
        .slot
        .map(|slot| saved_request(workspace, slot))
        .transpose()?;
    let mut base = edit
        .base
        .clone()
        .or_else(|| saved.cloned())
        .unwrap_or_else(new_request);
    // O rascunho trocou a autenticação e a janela voltou para a do arquivo.
    if let Some(saved) = saved
        && edit.form.auth == AuthChoice::Keep
        && preserved_auth(base.auth_type).is_none()
    {
        base.auth_type = saved.auth_type;
        base.auth_name = saved.auth_name.clone();
        base.auth_value = saved.auth_value.clone();
    }
    let mut request = apply_form(&base, &edit.form)?;
    match saved {
        Some(saved) => {
            request.id = saved.id.clone();
            request.folder = saved.folder.clone();
        }
        None if edit.request_id.is_empty() || id_count(workspace, &edit.request_id) > 0 => {
            request.id = fresh_id();
        }
        None => request.id = edit.request_id.clone(),
    }
    Ok(request)
}

/// Remove o rascunho, se existir. Um campo `drafts` ilegível fica como está.
fn discard_in(workspace: &mut Workspace, draft_id: &str) -> Result<(), String> {
    let exists = workspace
        .list_drafts()
        .is_ok_and(|drafts| drafts.iter().any(|draft| draft.id == draft_id));
    if exists {
        workspace
            .discard_draft(draft_id)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

impl Store {
    /// Salva a requisição de uma aba, descarta o rascunho na mesma gravação e devolve a
    /// posição (coleção, requisição).
    pub fn save_edit(&mut self, edit: &Edit, active: Active) -> Result<(usize, usize), String> {
        let request = edited(&self.workspace, edit)?;
        let mut next = self.workspace.clone();
        let position = match edit.slot {
            Some((collection, index)) => {
                next.collections[collection].requests[index] = request;
                (collection, index)
            }
            None => {
                if next.collections.is_empty() {
                    next.create_collection("Minha coleção")
                        .map_err(|error| error.to_string())?;
                }
                let collection = next
                    .collections
                    .iter()
                    .position(|item| Some(&item.id) == edit.collection_id.as_ref())
                    .unwrap_or(0);
                let requests = &mut next.collections[collection].requests;
                requests.push(request);
                (collection, requests.len() - 1)
            }
        };
        if let Active::Id(id) = active {
            next.active_environment = id;
        }
        // Um rascunho de ID repetido fica no arquivo; não impede salvar.
        let _ = discard_in(&mut next, &edit.draft_id);
        self.write(next)?;
        Ok(position)
    }

    /// Guarda as edições como rascunhos, numa gravação só, sem tocar nas requisições.
    pub fn store_drafts(&mut self, edits: &[Edit]) -> Result<Vec<DraftState>, String> {
        let mut next = self.workspace.clone();
        let mut states = Vec::with_capacity(edits.len());
        for edit in edits {
            let saved = match edit.slot {
                Some(slot) => Some(saved_request(&self.workspace, slot)?),
                None => None,
            };
            if saved.is_some_and(|saved| id_count(&self.workspace, &saved.id) > 1) {
                states.push(DraftState::Blocked(
                    "O ID desta requisição está repetido no arquivo.".to_owned(),
                ));
                continue;
            }
            // Um ID de rascunho repetido impede só esta aba, não as outras.
            let ambiguous = next.list_drafts().is_ok_and(|drafts| {
                drafts
                    .iter()
                    .filter(|draft| draft.id == edit.draft_id)
                    .count()
                    > 1
            });
            if ambiguous {
                states.push(DraftState::Blocked(
                    OrganizeError::AmbiguousDraft.to_string(),
                ));
                continue;
            }
            let request = match edited(&self.workspace, edit) {
                Ok(request) => request,
                Err(reason) => {
                    states.push(DraftState::Blocked(reason));
                    continue;
                }
            };
            if saved == Some(&request) {
                discard_in(&mut next, &edit.draft_id)?;
                states.push(DraftState::Clean);
                continue;
            }
            next.save_draft(Draft {
                id: edit.draft_id.clone(),
                collection_id: edit.collection_id.clone(),
                request,
            })
            .map_err(|error| error.to_string())?;
            states.push(DraftState::Stored);
        }
        if next != self.workspace {
            self.write(next)?;
        }
        Ok(states)
    }

    pub fn discard_draft(&mut self, draft_id: &str) -> Result<(), String> {
        let mut next = self.workspace.clone();
        discard_in(&mut next, draft_id)?;
        if next != self.workspace {
            self.write(next)?;
        }
        Ok(())
    }

    /// Rascunhos do arquivo e o aviso sobre os que não puderam voltar.
    pub fn recover_drafts(&self) -> (Vec<Recovered>, Option<String>) {
        let drafts = match self.workspace.list_drafts() {
            Ok(drafts) => drafts,
            Err(error) => {
                return (
                    Vec::new(),
                    Some(format!(
                        "{error} Os rascunhos não são recuperados nem guardados; o campo é mantido."
                    )),
                );
            }
        };
        let mut recovered: Vec<Recovered> = Vec::new();
        let mut notice = None;
        for draft in drafts {
            let mut matches =
                self.workspace
                    .collections
                    .iter()
                    .enumerate()
                    .flat_map(|(collection, item)| {
                        item.requests
                            .iter()
                            .enumerate()
                            .filter(|(_, request)| request.id == draft.request.id)
                            .map(move |(index, _)| (collection, index))
                    });
            let slot = matches.next();
            if matches.next().is_some() {
                notice = Some(format!(
                    "O rascunho de \"{}\" não foi aberto: o ID está repetido no arquivo. Ele continua guardado.",
                    draft.request.name
                ));
                continue;
            }
            if slot.is_some() && recovered.iter().any(|other| other.slot == slot) {
                continue;
            }
            recovered.push(Recovered {
                draft_id: draft.id,
                slot,
                collection_id: draft.collection_id,
                request: draft.request,
            });
        }
        (recovered, notice)
    }
}

/// ID para uma aba nova e para o rascunho dela.
pub fn new_id() -> String {
    fresh_id()
}
