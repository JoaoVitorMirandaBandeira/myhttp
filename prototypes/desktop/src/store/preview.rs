//! Envio e inspeção pelo núcleo, sobre o que está na tela.
//!
//! Cada operação monta um `Workspace` descartável com uma coleção, o ambiente ativo e uma
//! única requisição, e o entrega ao núcleo. Nenhuma regra de precedência ou de herança é
//! repetida aqui.

use std::{
    cell::LazyCell,
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
};

use http::header::{AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION};
use myhttp_core::{
    AuthType, BodyType, Collection, Environment, PrepareError, PreparedRequest, Request, Scope,
    Workspace,
};
use regex::{Captures, Regex};

use super::{
    Edit, EnvForm, NodeRef, ScopeForm, Store, apply_scope, collect_variables, drafts, env_form,
    new_request, query_pairs, scope_target, scopes::Variables, variable_name_error,
};
use crate::{auth_response::known_scheme, demo::SendError};

const PREVIEW_ID: &str = "previa";
pub const MASK: &str = "••••";

/// O que está na tela e ainda pode não estar no arquivo.
#[derive(Clone, Debug, Default)]
pub struct Screen {
    /// Ambiente ativo, como o editor o mostra.
    pub environment: Option<EnvForm>,
    /// Posição desse ambiente no arquivo; ausente se ele ainda não foi salvo.
    pub environment_slot: Option<usize>,
    /// Abas de coleção e pasta com alterações.
    pub scopes: Vec<(NodeRef, ScopeForm)>,
}

// Mesmos nomes e prefixo de `myhttp-secrets`, que o desktop não pode incluir: ele liga o
// `oo7` com tokio e o GPUI usa async-io.
pub(super) const SECRET_REF_PREFIX: &str = "myhttp-secret://";
const SENSITIVE_PARTS: [&str; 16] = [
    "token",
    "secret",
    "segredo",
    "password",
    "senha",
    "passwd",
    "api_key",
    "api-key",
    "apikey",
    "auth",
    "credential",
    "private_key",
    "client_secret",
    "access_key",
    "bearer",
    "cookie",
];

/// Nome de variável, cabeçalho ou parâmetro cujo valor costuma ser credencial.
pub fn sensitive_name(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    SENSITIVE_PARTS.iter().any(|part| name.contains(part))
}

/// A mesma expressão do núcleo.
pub(super) static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([^{}]+?)\s*\}\}").expect("expressão de variável válida"));

/// Como `sensitive_name`, sobre o nome de cabeçalho já resolvido. Um nome que não resolve
/// pode ser o de uma credencial, e conta como sensível.
pub fn sensitive_header<'a>(name: &str, value: impl Fn(&str) -> Option<&'a str>) -> bool {
    let resolved = REFERENCE.replace_all(name, |capture: &Captures<'_>| {
        value(capture[1].trim()).map_or_else(|| capture[0].to_owned(), str::to_owned)
    });
    resolved.contains("{{") || sensitive_name(&resolved)
}

/// Nomes referenciados num texto.
fn references(text: &str) -> impl Iterator<Item = &str> {
    REFERENCE
        .captures_iter(text)
        .filter_map(|capture| Some(capture.get(1)?.as_str().trim()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsedVariable {
    pub name: String,
    /// Definição vencedora, mascarada se for sensível.
    pub value: String,
    pub sensitive: bool,
    pub origin: String,
    /// Escopos que também a definem e perderam.
    pub overrides: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveAuth {
    pub kind: AuthType,
    /// Onde a regra foi configurada, em texto.
    pub origin: String,
    /// Pasta ou coleção que a define.
    pub node: Option<NodeRef>,
}

pub struct PreparedSend {
    pub request: PreparedRequest,
    pub auth: EffectiveAuth,
    pub credentials: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Inspected {
    pub variables: Vec<UsedVariable>,
    /// Referências ausentes ou circulares, com campo e variável.
    pub errors: Vec<String>,
    pub auth: EffectiveAuth,
}

/// Os escopos de uma requisição, como estão na tela.
#[derive(Clone)]
pub struct Scopes {
    /// Uma coleção sem requisições e o ambiente ativo.
    workspace: Workspace,
    /// Pasta e variáveis próprias da requisição.
    request: Request,
    secrets: HashSet<String>,
    /// Nomes inválidos já salvos no ambiente; só impedem o envio de quem os usa.
    invalid: HashSet<String>,
}

impl Store {
    /// Escopos da requisição de uma aba. Não depende de o formulário poder ser salvo.
    pub fn scopes(
        &self,
        slot: Option<(usize, usize)>,
        collection_id: Option<&str>,
        base: Option<&Request>,
        screen: &Screen,
    ) -> Result<Scopes, String> {
        let collections = &self.workspace().collections;
        let saved = slot
            .and_then(|(collection, request)| collections.get(collection)?.requests.get(request));
        let collection = slot
            .map(|(collection, _)| collection)
            .or_else(|| {
                collections
                    .iter()
                    .position(|item| Some(item.id.as_str()) == collection_id)
            })
            .and_then(|index| collections.get(index))
            .or_else(|| collections.first());
        let mut collection = match collection {
            Some(collection) => Collection {
                id: collection.id.clone(),
                name: collection.name.clone(),
                folders: collection.folders.clone(),
                requests: Vec::new(),
                variables: collection.variables.clone(),
                auth_type: collection.auth_type,
                auth_name: collection.auth_name.clone(),
                auth_value: collection.auth_value.clone(),
                extra: BTreeMap::new(),
            },
            None => Collection {
                id: PREVIEW_ID.to_owned(),
                name: "Minha coleção".to_owned(),
                folders: Vec::new(),
                requests: Vec::new(),
                variables: Variables::new(),
                auth_type: AuthType::Inherit,
                auth_name: String::new(),
                auth_value: String::new(),
                extra: BTreeMap::new(),
            },
        };
        for (node, form) in &screen.scopes {
            if let Some((id, path)) = scope_target(node)
                && id == collection.id
            {
                apply_scope(&mut collection, path, form)
                    .map_err(|error| format!("Pasta ou coleção não salva: {error}"))?;
            }
        }

        let mut request = base.or(saved).cloned().unwrap_or_else(new_request);
        if let Some(saved) = saved {
            request.folder.clone_from(&saved.folder);
        }

        let mut workspace = Workspace {
            collections: vec![collection],
            ..Workspace::default()
        };
        let mut secrets = HashSet::new();
        let mut invalid = HashSet::new();
        if let Some(form) = &screen.environment {
            let enabled = || form.variables.iter().filter(|variable| variable.enabled);
            // Só o ambiente que a tela mostra: o mesmo nome salvo em outro não o libera.
            let saved_names: HashSet<String> = screen
                .environment_slot
                .and_then(|slot| self.workspace().environments.get(slot))
                .map(|environment| env_form(environment).variables)
                .unwrap_or_default()
                .into_iter()
                .map(|variable| variable.name)
                .collect();
            // Um nome inválido ainda não salvo continua recusado logo aqui.
            let (old, rows): (Vec<_>, Vec<_>) = enabled().partition(|variable| {
                // A linha em branco do editor não é uma variável.
                !(variable.name.is_empty() && variable.value.is_empty())
                    && variable_name_error(&variable.name).is_some()
                    && saved_names.contains(&variable.name)
            });
            let in_environment = |error| format!("Ambiente \"{}\": {error}", form.name);
            let mut variables = collect_variables(
                rows.iter()
                    .map(|variable| (variable.name.as_str(), variable.value.as_str())),
            )
            .map_err(in_environment)?;
            for variable in old {
                if variables
                    .insert(variable.name.clone(), variable.value.clone())
                    .is_some()
                {
                    return Err(in_environment(format!(
                        "A variável \"{}\" está repetida.",
                        variable.name
                    )));
                }
                invalid.insert(variable.name.clone());
            }
            secrets.extend(
                enabled()
                    .filter(|variable| variable.secret)
                    .map(|variable| variable.name.clone()),
            );
            workspace.environments.push(Environment {
                id: PREVIEW_ID.to_owned(),
                name: form.name.clone(),
                variables,
                extra: BTreeMap::new(),
            });
            workspace.active_environment = PREVIEW_ID.to_owned();
        }
        Ok(Scopes {
            workspace,
            request,
            secrets,
            invalid,
        })
    }

    /// A requisição que a aba gravaria.
    pub fn edited(&self, edit: &Edit) -> Result<Request, String> {
        drafts::edited(self.workspace(), edit)
    }

    /// A requisição que a aba gravaria, e os escopos dela.
    fn edited_scopes(&self, edit: &Edit, screen: &Screen) -> Result<(Scopes, Request), String> {
        let request = self.edited(edit)?;
        let scopes = self.scopes(
            edit.slot,
            edit.collection_id.as_deref(),
            edit.base.as_ref(),
            screen,
        )?;
        Ok((scopes, request))
    }

    /// Prepara o envio pelo núcleo. O que o formulário não representa não é enviado.
    pub fn prepare(&self, edit: &Edit, screen: &Screen) -> Result<PreparedSend, SendError> {
        let (scopes, request) = self
            .edited_scopes(edit, screen)
            .map_err(|detail| SendError {
                title: "Requisição não enviada",
                detail,
            })?;
        scopes.prepare(request)
    }

    pub fn inspect(&self, edit: &Edit, screen: &Screen) -> Result<Inspected, String> {
        let (scopes, request) = self.edited_scopes(edit, screen)?;
        Ok(scopes.inspect(&request))
    }
}

fn send_error(error: PrepareError) -> SendError {
    let title = match &error {
        PrepareError::Undefined { .. } => "Variável não definida",
        PrepareError::VariableCycle { .. } => "Referência circular",
        PrepareError::Url => "URL inválida",
        PrepareError::Header => "Cabeçalho inválido",
        PrepareError::Secret(_) => "Credencial não suportada",
        _ => "Requisição não enviada",
    };
    SendError {
        title,
        detail: error.to_string(),
    }
}

/// Uma requisição sem nenhum texto, na pasta e com as variáveis da original.
fn blank(request: &Request) -> Request {
    Request {
        id: PREVIEW_ID.to_owned(),
        method: "GET".to_owned(),
        url: String::new(),
        headers: String::new(),
        params: String::new(),
        body_type: BodyType::None,
        body: String::new(),
        auth_type: AuthType::None,
        auth_name: String::new(),
        auth_value: String::new(),
        ..request.clone()
    }
}

impl Scopes {
    fn with(&self, mut request: Request) -> Workspace {
        request.id = PREVIEW_ID.to_owned();
        let mut workspace = self.workspace.clone();
        workspace.collections[0].requests = vec![request];
        workspace
    }

    /// Recusa de um nome inválido do ambiente que a requisição usa, direta ou indiretamente.
    /// Quem diz o que é usado, e qual definição vence, é o núcleo.
    fn invalid_used(&self, workspace: &Workspace) -> Option<String> {
        if self.invalid.is_empty() {
            return None;
        }
        let name = match workspace.inspect(PREVIEW_ID) {
            Ok(inspection) => inspection
                .variables
                .iter()
                .find(|(name, scopes)| {
                    self.invalid.contains(**name)
                        && matches!(scopes.first(), Some(Scope::Environment(_)))
                })
                .map(|(name, _)| (*name).to_owned()),
            // O núcleo procura o nome sem os espaços das pontas.
            Err(PrepareError::Undefined { name, .. }) => self
                .invalid
                .iter()
                .find(|invalid| invalid.trim() == name)
                .cloned(),
            Err(_) => None,
        }?;
        let environment = &workspace.environments.first()?.name;
        variable_name_error(&name).map(|error| format!("Ambiente \"{environment}\": {error}"))
    }

    fn prepare(&self, request: Request) -> Result<PreparedSend, SendError> {
        let (auth, auth_name, auth_value) = self.auth(&request);
        let workspace = self.with(request);
        if let Some(detail) = self.invalid_used(&workspace) {
            return Err(SendError {
                title: "Requisição não enviada",
                detail,
            });
        }
        let mut prepared = workspace
            .prepare_with_secrets(PREVIEW_ID, |text| {
                if text.contains(SECRET_REF_PREFIX) {
                    // Sem o cofre, a referência seria enviada como texto.
                    Err(PrepareError::Secret(
                        "esta janela ainda não lê o cofre; envie pela linha de comando.".to_owned(),
                    ))
                } else {
                    Ok(None)
                }
            })
            .map_err(send_error)?;
        let request = &workspace.collections[0].requests[0];
        let mut credentials = Vec::new();
        let auth_query = match auth.kind {
            AuthType::Basic | AuthType::ApiQuery => {
                let mut probe = blank(request);
                probe.url = "http://localhost/".to_owned();
                probe.body_type = BodyType::Text;
                let mut probe = self.with(probe);
                let name = resolve_text(&mut probe, auth_name);
                if auth.kind == AuthType::Basic {
                    credentials.extend(name);
                    credentials.extend(resolve_text(&mut probe, auth_value));
                    None
                } else {
                    name
                }
            }
            _ => None,
        };
        for (name, value) in &mut prepared.headers {
            let api_key = auth.kind == AuthType::ApiHeader && value.is_sensitive();
            // O transporte não repassa os marcados a outra origem num redirecionamento.
            if sensitive_name(name.as_str()) {
                value.set_sensitive(true);
            }
            if !value.is_sensitive() {
                continue;
            }
            let value = String::from_utf8_lossy(value.as_bytes());
            if !api_key && (*name == AUTHORIZATION || *name == PROXY_AUTHORIZATION) {
                let value = value.trim();
                let parameter = match value.split_once(char::is_whitespace) {
                    Some((_, parameter)) => parameter,
                    // Só o esquema, com o token vazio: não há credencial.
                    None if known_scheme(value).is_some() => continue,
                    None => value,
                };
                credentials.push(parameter.trim().to_owned());
            } else if !api_key && *name == COOKIE {
                credentials.extend(value.split(';').filter_map(|pair| {
                    let (_, value) = pair.split_once('=')?;
                    Some(value.trim().trim_matches('"').to_owned())
                }));
            } else {
                credentials.push(value.into_owned());
            }
        }
        let mut collect_parameters = |encoded: &str, auth_param: Option<&str>| {
            for (name, value, raw) in encoded.split('&').filter_map(|pair| {
                let (_, raw) = pair.split_once('=')?;
                let (name, value) = url::form_urlencoded::parse(pair.as_bytes()).next()?;
                Some((name, value, raw))
            }) {
                if sensitive_name(&name) || Some(name.as_ref()) == auth_param {
                    if raw != value && value.trim().chars().count() >= 4 {
                        credentials.push(raw.to_owned());
                    }
                    credentials.push(value.into_owned());
                }
            }
        };
        collect_parameters(
            prepared.url.query().unwrap_or_default(),
            auth_query.as_deref(),
        );
        if request.body_type == BodyType::Form
            && let Some(body) = &prepared.body
        {
            collect_parameters(&String::from_utf8_lossy(body), None);
        }
        Ok(PreparedSend {
            request: prepared,
            auth,
            credentials,
        })
    }

    fn variable_maps(&mut self) -> impl Iterator<Item = &mut Variables> {
        let collection = &mut self.workspace.collections[0];
        std::iter::once(&mut self.request.variables)
            .chain(
                self.workspace
                    .environments
                    .iter_mut()
                    .map(|environment| &mut environment.variables),
            )
            .chain(
                collection
                    .folders
                    .iter_mut()
                    .map(|folder| &mut folder.variables),
            )
            .chain(std::iter::once(&mut collection.variables))
    }

    fn definitions(&self) -> impl Iterator<Item = (&String, &String)> {
        let collection = &self.workspace.collections[0];
        self.request
            .variables
            .iter()
            .chain(
                self.workspace
                    .environments
                    .iter()
                    .flat_map(|environment| &environment.variables),
            )
            .chain(
                collection
                    .folders
                    .iter()
                    .flat_map(|folder| &folder.variables),
            )
            .chain(&collection.variables)
    }

    /// Variáveis marcadas como secretas, com nome de credencial ou usadas num campo
    /// sensível, e tudo o que elas referenciam.
    fn sensitive(&self, request: Option<&Request>) -> HashSet<String> {
        let collection = &self.workspace.collections[0];
        let mut names = self.secrets.clone();
        for (name, value) in self.definitions() {
            if sensitive_name(name) || value.contains(SECRET_REF_PREFIX) {
                names.insert(name.clone());
            }
        }
        let mut fields: Vec<&str> = collection
            .folders
            .iter()
            .map(|folder| folder.auth_value.as_str())
            .chain([collection.auth_value.as_str()])
            .collect();
        if let Some(request) = request {
            fields.push(&request.auth_value);
            let form = (request.body_type == BodyType::Form)
                .then_some(request.body.lines())
                .into_iter()
                .flatten();
            let pairs = request
                .headers
                .lines()
                .filter_map(|line| line.split_once(':'))
                .chain(
                    request
                        .params
                        .lines()
                        .chain(form)
                        .filter_map(|line| line.split_once('=')),
                )
                .chain(query_pairs(&request.url));
            // Só resolve as variáveis se algum nome usar uma.
            let values = LazyCell::new(|| self.values(false, None));
            fields.extend(
                pairs
                    .filter(|(name, _)| {
                        sensitive_header(name, |variable| values.get(variable).map(String::as_str))
                    })
                    .map(|(_, value)| value),
            );
        }
        names.extend(fields.into_iter().flat_map(references).map(str::to_owned));
        let mut pending: Vec<String> = names.iter().cloned().collect();
        while let Some(name) = pending.pop() {
            for (_, value) in self.definitions().filter(|(other, _)| **other == name) {
                for reference in references(value) {
                    if names.insert(reference.to_owned()) {
                        pending.push(reference.to_owned());
                    }
                }
            }
        }
        names
    }

    /// Valor final de cada variável que resolve, para destacar e prever o texto na tela.
    pub fn values(&self, masked: bool, request: Option<&Request>) -> HashMap<String, String> {
        let mut scopes = self.clone();
        if masked {
            let sensitive = self.sensitive(request);
            for variables in scopes.variable_maps() {
                for (name, value) in variables {
                    if sensitive.contains(name) {
                        *value = MASK.to_owned();
                    }
                }
            }
        }
        let names: HashSet<String> = scopes.definitions().map(|(name, _)| name.clone()).collect();
        // O corpo de texto é o único campo que o núcleo devolve sem codificar.
        let mut probe = blank(&scopes.request);
        probe.url = "http://localhost/".to_owned();
        probe.body_type = BodyType::Text;
        let mut workspace = scopes.with(probe);
        names
            .into_iter()
            .filter_map(|name| {
                let value = resolve_text(&mut workspace, format!("{{{{{name}}}}}"))?;
                Some((name, value))
            })
            .collect()
    }

    fn label(&self, scope: Scope<'_>) -> (String, Option<NodeRef>) {
        let id = self.workspace.collections[0].id.clone();
        match scope {
            Scope::Request(_) => ("Requisição".to_owned(), None),
            Scope::Environment(environment) => (format!("Ambiente {}", environment.name), None),
            Scope::Folder(folder) => (
                format!("Pasta {}", folder.path),
                Some(NodeRef::Folder {
                    collection: id,
                    path: folder.path.clone(),
                }),
            ),
            Scope::Collection(collection) => (
                format!("Coleção {}", collection.name),
                Some(NodeRef::Collection(id)),
            ),
        }
    }

    /// Regra em vigor e os textos dela.
    fn auth(&self, request: &Request) -> (EffectiveAuth, String, String) {
        let mut probe = blank(request);
        probe.auth_type = request.auth_type;
        let mut workspace = self.with(probe);
        // Sem textos, a regra aparece mesmo que eles citem uma variável ausente.
        let collection = &mut workspace.collections[0];
        collection.auth_name.clear();
        collection.auth_value.clear();
        for folder in &mut collection.folders {
            folder.auth_name.clear();
            folder.auth_value.clear();
        }
        let mut auth = EffectiveAuth {
            kind: AuthType::None,
            origin: "nenhum escopo define uma regra".to_owned(),
            node: None,
        };
        if let Ok(inspection) = workspace.inspect(PREVIEW_ID) {
            auth.kind = inspection.auth_type;
            if let Some(scope) = inspection.auth_origin {
                (auth.origin, auth.node) = self.label(scope);
            }
        }
        let collection = &self.workspace.collections[0];
        let (name, value) = match &auth.node {
            Some(NodeRef::Collection(_)) => (&collection.auth_name, &collection.auth_value),
            Some(NodeRef::Folder { path, .. }) => collection
                .folders
                .iter()
                .find(|folder| folder.path == *path)
                .map_or((&request.auth_name, &request.auth_value), |folder| {
                    (&folder.auth_name, &folder.auth_value)
                }),
            _ => (&request.auth_name, &request.auth_value),
        };
        let (name, value) = (name.clone(), value.clone());
        (auth, name, value)
    }

    /// Regra em vigor quando a requisição usa o tipo dado, mesmo que o resto do
    /// formulário não possa ser gravado.
    pub fn rule(&self, kind: AuthType) -> EffectiveAuth {
        let mut request = self.request.clone();
        request.auth_type = kind;
        self.auth(&request).0
    }

    /// Um campo e uma referência por vez: o núcleo para no primeiro erro, e assim todas as
    /// variáveis e todos os erros aparecem, com o campo certo.
    pub fn inspect(&self, request: &Request) -> Inspected {
        let (auth, auth_name, auth_value) = self.auth(request);
        let mut probes = Vec::new();
        let mut field = |text: &str, set: &dyn Fn(&mut Request, String)| {
            for name in references(text) {
                let mut probe = blank(request);
                set(&mut probe, format!("{{{{{name}}}}}"));
                probes.push(probe);
            }
        };
        field(&request.url, &|probe, reference| probe.url = reference);
        for (index, line) in request.headers.lines().enumerate() {
            field(line, &|probe, reference| {
                probe.headers = format!("{}h:{reference}", "\n".repeat(index));
            });
        }
        for (index, line) in request.params.lines().enumerate() {
            field(line, &|probe, reference| {
                probe.params = format!("{}p={reference}", "\n".repeat(index));
            });
        }
        if auth.kind != AuthType::None && auth.kind != AuthType::Inherit {
            field(&auth_name, &|probe, reference| {
                probe.auth_type = auth.kind;
                probe.auth_name = reference;
            });
            field(&auth_value, &|probe, reference| {
                probe.auth_type = auth.kind;
                probe.auth_value = reference;
            });
        }
        match request.body_type {
            BodyType::None => {}
            BodyType::Form => {
                for (index, line) in request.body.lines().enumerate() {
                    field(line, &|probe, reference| {
                        probe.body_type = BodyType::Form;
                        probe.body = format!("{}k={reference}", "\n".repeat(index));
                    });
                }
            }
            kind => field(&request.body, &|probe, reference| {
                probe.body_type = kind;
                probe.body = reference;
            }),
        }

        let mut effective = request.clone();
        effective.auth_value.clone_from(&auth_value);
        let sensitive = self.sensitive(Some(&effective));
        let mut variables = BTreeMap::new();
        let mut errors: Vec<String> = Vec::new();
        for probe in probes {
            let workspace = self.with(probe);
            if let Some(error) = self.invalid_used(&workspace)
                && !errors.contains(&error)
            {
                errors.push(error);
            }
            match workspace.inspect(PREVIEW_ID) {
                Ok(inspection) => {
                    for (name, scopes) in inspection.variables {
                        let Some((&winner, others)) = scopes.split_first() else {
                            continue;
                        };
                        let value = match winner {
                            Scope::Collection(item) => item.variables.get(name),
                            Scope::Folder(item) => item.variables.get(name),
                            Scope::Environment(item) => item.variables.get(name),
                            Scope::Request(item) => item.variables.get(name),
                        };
                        let secret = sensitive.contains(name);
                        variables.insert(
                            name.to_owned(),
                            UsedVariable {
                                name: name.to_owned(),
                                value: if secret {
                                    MASK.to_owned()
                                } else {
                                    value.cloned().unwrap_or_default()
                                },
                                sensitive: secret,
                                origin: self.label(winner).0,
                                overrides: others
                                    .iter()
                                    .map(|&scope| self.label(scope).0)
                                    .collect(),
                            },
                        );
                    }
                }
                Err(error) => {
                    let error = error.to_string();
                    if !errors.contains(&error) {
                        errors.push(error);
                    }
                }
            }
        }
        Inspected {
            variables: variables.into_values().collect(),
            errors,
            auth,
        }
    }
}

fn resolve_text(workspace: &mut Workspace, text: String) -> Option<String> {
    workspace.collections[0].requests[0].body = text;
    let body = workspace.prepare(PREVIEW_ID).ok()?.body?;
    String::from_utf8(body).ok()
}
