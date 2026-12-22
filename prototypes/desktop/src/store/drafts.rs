//! Edições ainda não salvas: guardadas em `drafts` do próprio arquivo, recuperadas ao
//! reabrir e descartadas ao salvar.

use myhttp_core::{Draft, OrganizeError, PairLine, Request, Workspace, read_pair_lines};
use serde_json::Value;

use super::{Active, Form, REDACTED_DRAFT, Store, apply_form, fresh_id, new_request};

const KEPT_NOTICE: &str = "Salvo. O token, a senha ou o cabeçalho que não voltou no rascunho continua com o valor do arquivo; para apagá-lo, mude o tipo de autenticação ou remova o cabeçalho.";

/// Cabeçalhos com este nome, ativos ou desativados.
fn headers_named<'a>(headers: &'a str, name: &'a str) -> impl Iterator<Item = PairLine<'a>> {
    read_pair_lines(headers, ':').filter(move |line| line.name.eq_ignore_ascii_case(name))
}

/// Campos que uma versão anterior tirou do rascunho antes de guardá-lo, lidos do marcador
/// `desktop_redacted_draft`. Só rascunhos antigos têm o marcador.
struct Missing {
    auth: bool,
    headers: Vec<String>,
}

impl Missing {
    fn read(request: &Request) -> Self {
        let marker = request.extra.get(REDACTED_DRAFT);
        let field = |name| marker.and_then(|marker| marker.get(name));
        Self {
            auth: field("auth").and_then(Value::as_bool) == Some(true),
            headers: field("headers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|name| name.as_str().map(str::to_owned))
                .collect(),
        }
    }
}

/// Repõe o valor do arquivo no que um rascunho antigo tirou e continua vazio. Trocar o
/// tipo de autenticação ou remover o cabeçalho apaga. Devolve se repôs algo.
fn keep_saved(request: &mut Request, saved: &Request, missing: &Missing) -> bool {
    let mut kept = false;
    // Com outro tipo, a senha salva viraria token.
    if missing.auth
        && request.auth_type == saved.auth_type
        && request.auth_value.trim().is_empty()
        && !saved.auth_value.trim().is_empty()
    {
        request.auth_value.clone_from(&saved.auth_value);
        kept = true;
    }
    for name in &missing.headers {
        // A n-ésima linha do cabeçalho recebe o n-ésimo valor do arquivo.
        let mut old = headers_named(&saved.headers, name).map(|line| line.value.trim());
        let lines: Vec<String> = request
            .headers
            .split('\n')
            .map(|line| {
                // `key` mantém o `# ` de uma linha desativada.
                if let Some((key, _)) = line.split_once(':')
                    && let Some(pair) = read_pair_lines(line, ':').next()
                    && pair.name.eq_ignore_ascii_case(name)
                    && let Some(old) = old.next()
                    && pair.value.trim().is_empty()
                    && !old.is_empty()
                {
                    kept = true;
                    format!("{key}: {old}")
                } else {
                    line.to_owned()
                }
            })
            .collect();
        request.headers = lines.join("\n");
    }
    kept
}

/// Onde a requisição salva ficou e o que avisar sobre ela.
#[derive(Debug)]
pub struct SavedEdit {
    /// Posição (coleção, requisição).
    pub slot: (usize, usize),
    /// Há valor do arquivo mantido, que a aba não mostra.
    pub notice: Option<String>,
}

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
pub(super) fn edited(workspace: &Workspace, edit: &Edit) -> Result<Request, String> {
    let saved = edit
        .slot
        .map(|slot| saved_request(workspace, slot))
        .transpose()?;
    let base = edit
        .base
        .clone()
        .or_else(|| saved.cloned())
        .unwrap_or_else(new_request);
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
    /// Salva a requisição de uma aba e descarta o rascunho na mesma gravação.
    pub fn save_edit(&mut self, edit: &Edit, active: Active) -> Result<SavedEdit, String> {
        let mut request = edited(&self.workspace, edit)?;
        let mut notice = None;
        // Só a aba recuperada voltou sem o que um rascunho antigo tirou.
        if edit.base.is_some()
            && let Some(slot) = edit.slot
            && let Ok(drafts) = self.workspace.list_drafts()
            && let Some(draft) = drafts.iter().find(|draft| draft.id == edit.draft_id)
            && keep_saved(
                &mut request,
                saved_request(&self.workspace, slot)?,
                &Missing::read(&draft.request),
            )
        {
            notice = Some(KEPT_NOTICE.to_owned());
        }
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
        Ok(SavedEdit {
            slot: position,
            notice,
        })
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
            let mut previous = next.list_drafts().unwrap_or_default();
            previous.retain(|draft| draft.id == edit.draft_id);
            if previous.len() > 1 {
                states.push(DraftState::Blocked(
                    OrganizeError::AmbiguousDraft.to_string(),
                ));
                continue;
            }
            let mut request = match edited(&self.workspace, edit) {
                Ok(request) => request,
                Err(reason) => {
                    states.push(DraftState::Blocked(reason));
                    continue;
                }
            };
            // O marcador de um rascunho antigo segue na aba recuperada até o arquivo ser
            // salvo, para que o valor que ainda está nele não seja apagado.
            if edit.base.is_some()
                && let Some(draft) = previous.first()
                && let Some(marker) = draft.request.extra.get(REDACTED_DRAFT)
            {
                request
                    .extra
                    .insert(REDACTED_DRAFT.to_owned(), marker.clone());
            } else if saved == Some(&request) {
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
            let mut request = draft.request;
            // O marcador de um rascunho antigo fica só no arquivo, para não chegar à
            // requisição salva.
            request.extra.remove(REDACTED_DRAFT);
            recovered.push(Recovered {
                draft_id: draft.id,
                slot,
                collection_id: draft.collection_id,
                request,
            });
        }
        (recovered, notice)
    }
}

/// ID para uma aba nova e para o rascunho dela.
pub fn new_id() -> String {
    fresh_id()
}
