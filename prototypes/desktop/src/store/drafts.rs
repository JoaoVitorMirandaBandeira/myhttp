//! Edições ainda não salvas: guardadas em `drafts` do próprio arquivo, recuperadas ao
//! reabrir e descartadas ao salvar.

use myhttp_core::{Draft, OrganizeError, PairLine, Request, Workspace, read_pair_lines};
use myhttp_secrets::SECRET_REF_PREFIX;
use serde_json::{Value, json};

use super::{
    Active, Form, REDACTED_DRAFT, Store, apply_form, fresh_id, new_request, preview::REFERENCE,
    sensitive_name,
};

const REDACTED_NOTICE: &str =
    "O token, a senha ou o cabeçalho de autorização ainda não salvo não foi guardado no rascunho.";
const RECOVERED_REDACTED_NOTICE: &str = "O token, a senha ou o cabeçalho de autorização ainda não salvo não voltou no rascunho; informe-o de novo.";
const KEPT_NOTICE: &str = "Salvo. O token, a senha ou o cabeçalho que não voltou no rascunho continua com o valor do arquivo; para apagá-lo, mude o tipo de autenticação ou remova o cabeçalho.";

/// Só referências que o envio resolve, com ou sem esquema; pode ir para o rascunho como
/// está. Um literal junto delas também é segredo.
fn is_reference(value: &str) -> bool {
    let value = value.trim();
    let value = match value.split_once(char::is_whitespace) {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("basic") =>
        {
            rest.trim_start()
        }
        _ => value,
    };
    if let Some(target) = value.strip_prefix(SECRET_REF_PREFIX) {
        return !target.contains(char::is_whitespace);
    }
    REFERENCE.is_match(value) && REFERENCE.replace_all(value, "").trim().is_empty()
}

/// Um valor literal e não vazio, que não pode ir para o rascunho antes de salvo.
fn is_literal_secret(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && !is_reference(value)
}

/// O valor já está no arquivo, mesmo que o tipo ou o nome da autenticação tenham mudado.
fn auth_is_saved(request: &Request, saved: Option<&Request>) -> bool {
    saved.is_some_and(|saved| saved.auth_value == request.auth_value)
}

/// Cabeçalhos com este nome, ativos ou desativados.
fn headers_named<'a>(headers: &'a str, name: &'a str) -> impl Iterator<Item = PairLine<'a>> {
    read_pair_lines(headers, ':').filter(move |line| line.name.eq_ignore_ascii_case(name))
}

/// Campos retirados de um rascunho desde o último salvamento do arquivo.
#[derive(Default)]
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

    fn marker(&self) -> Value {
        json!({ "auth": self.auth, "headers": self.headers })
    }

    fn is_empty(&self) -> bool {
        !self.auth && self.headers.is_empty()
    }

    /// Se algum campo retirado do rascunho continua vazio.
    fn unfilled(&self, request: &Request) -> bool {
        (self.auth && request.auth_value.trim().is_empty())
            || self.headers.iter().any(|name| {
                let values: Vec<&str> = headers_named(&request.headers, name)
                    .map(|line| line.value.trim())
                    .collect();
                values.is_empty() || values.iter().any(|value| value.is_empty())
            })
    }

    /// Soma o que já tinha sido retirado no rascunho anterior, mesmo que preenchido depois: o
    /// marcador só sai quando o arquivo é salvo.
    fn keep_previous(&mut self, previous: Self) {
        self.auth |= previous.auth;
        for name in previous.headers {
            let listed = self
                .headers
                .iter()
                .any(|other| other.eq_ignore_ascii_case(&name));
            if !listed {
                self.headers.push(name);
            }
        }
    }
}

/// Tira do rascunho os segredos literais que o arquivo ainda não tem. Referências
/// `{{variável}}` e `myhttp-secret://` ficam, e o que já está salvo também.
fn redact_unsaved(request: &mut Request, saved: Option<&Request>) -> Missing {
    let mut missing = Missing::default();
    if !auth_is_saved(request, saved) && is_literal_secret(&request.auth_value) {
        request.auth_value.clear();
        missing.auth = true;
    }
    let mut headers = String::with_capacity(request.headers.len());
    let mut first = true;
    for line in request.headers.split('\n') {
        if !first {
            headers.push('\n');
        }
        first = false;
        // `written` mantém o `# ` de uma linha desativada; `pair.name` vem sem ele.
        let Some(((written, _), pair)) =
            line.split_once(':').zip(read_pair_lines(line, ':').next())
        else {
            headers.push_str(line);
            continue;
        };
        let value = pair.value.trim();
        let same_as_saved = saved.is_some_and(|saved| {
            headers_named(&saved.headers, pair.name).any(|other| other.value.trim() == value)
        });
        if sensitive_name(pair.name) && is_literal_secret(value) && !same_as_saved {
            headers.push_str(written);
            headers.push(':');
            missing.headers.push(pair.name.to_owned());
        } else {
            headers.push_str(line);
        }
    }
    if !missing.headers.is_empty() {
        request.headers = headers;
    }
    missing
}

/// Repõe o valor do arquivo no que foi retirado do rascunho e continua vazio. Trocar o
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
    /// Guardado sem o segredo literal que ainda não estava salvo; a aba segue não salva.
    Redacted(String),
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
        // Só a aba recuperada voltou sem o que foi retirado.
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
            let mut missing = redact_unsaved(&mut request, saved);
            let redacted = !missing.is_empty();
            // A aba recuperada voltou sem o que foi retirado; o marcador segue até salvar o arquivo.
            if edit.base.is_some()
                && let Some(previous) = previous.first()
            {
                missing.keep_previous(Missing::read(&previous.request));
            }
            if !missing.is_empty() {
                request
                    .extra
                    .insert(REDACTED_DRAFT.to_owned(), missing.marker());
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
            states.push(if redacted {
                DraftState::Redacted(REDACTED_NOTICE.to_owned())
            } else {
                DraftState::Stored
            });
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
        let mut any_redacted = false;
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
            // O marcador fica só no arquivo, para não chegar à requisição salva. O aviso vale
            // só para o que ainda está vazio.
            let missing = Missing::read(&request);
            request.extra.remove(REDACTED_DRAFT);
            any_redacted |= missing.unfilled(&request);
            recovered.push(Recovered {
                draft_id: draft.id,
                slot,
                collection_id: draft.collection_id,
                request,
            });
        }
        if any_redacted {
            notice = Some(match notice {
                Some(existing) => format!("{existing} {RECOVERED_REDACTED_NOTICE}"),
                None => RECOVERED_REDACTED_NOTICE.to_owned(),
            });
        }
        (recovered, notice)
    }
}

/// ID para uma aba nova e para o rascunho dela.
pub fn new_id() -> String {
    fresh_id()
}
