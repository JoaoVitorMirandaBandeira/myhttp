//! Envio e inspeção pelo núcleo, sobre o que está na tela.
//!
//! Cada operação monta um `Workspace` descartável com uma coleção, o ambiente ativo e uma
//! única requisição, e o entrega ao núcleo. Nenhuma regra de precedência ou de herança é
//! repetida aqui.

use std::{
    cell::LazyCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::LazyLock,
};

use http::header::{AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION};
use myhttp_core::{
    AuthType, BodyType, Collection, Environment, FAKE_KEYS, FAKE_PREFIX, GraphQl, HeaderState,
    PrepareError, PreparedRequest, Request, Scope, Upload, UploadField, Workspace, fake_key,
    is_variable_name, read_pair_lines, resolve_json_preview,
};
use myhttp_secrets::is_sensitive_variable_name;
use regex::{Captures, Regex};

#[cfg(test)]
use super::vault::Prepared;
use super::{
    Edit, EnvForm, NodeRef, ScopeForm, Store, apply_scope, collect_variables, drafts, env_form,
    new_request, query_pairs, scope_target,
    scopes::Variables,
    upload::{UploadPreview, build_upload_preview, resolve_template},
    variable_name_error,
    vault::{FROM_VAULT, Outgoing, from_vault},
};
use crate::{auth_response::known_scheme, demo::SendError};

pub(super) const PREVIEW_ID: &str = "previa";
pub const MASK: &str = "••••";
/// Origem das sugestões de `{{faker.…}}`, depois das variáveis do usuário.
pub const FAKE_ORIGIN: &str = "Dados falsos";
/// Valor mostrado na prévia para `faker.…`: o envio gera outro a cada vez.
const FAKE_CHANGES: &str = "muda a cada envio";

/// Nome `faker.<chave>` e exemplo fixo de cada chave de dados falsos.
pub fn fake_examples() -> impl Iterator<Item = (String, &'static str)> {
    FAKE_KEYS
        .iter()
        .map(|key| (format!("{FAKE_PREFIX}{}", key.name), key.example))
}

/// Acrescenta os exemplos aos valores que a prévia de upload resolve, sem trocar os definidos.
fn with_fake_examples(mut values: HashMap<String, String>) -> HashMap<String, String> {
    for (name, example) in fake_examples() {
        values.entry(name).or_insert_with(|| example.to_owned());
    }
    values
}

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

/// Nome de variável, cabeçalho ou parâmetro cujo valor costuma ser credencial.
pub fn sensitive_name(name: &str) -> bool {
    // A regra do cofre é para variáveis: cabeçalhos usam hífen e há também os cookies.
    let name = name.to_ascii_lowercase().replace('-', "_");
    is_sensitive_variable_name(&name) || name.contains("cookie")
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

/// Linhas ativas e a posição de cada uma; as desativadas não são resolvidas no envio.
fn active_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    // O separador não muda o que está desativado.
    text.lines()
        .enumerate()
        .filter(|(_, line)| read_pair_lines(line, '=').any(|pair| pair.enabled))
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
    /// Um texto da regra é uma referência escrita direto nele.
    pub from_vault: bool,
}

#[derive(Clone, Debug)]
pub struct Inspected {
    pub variables: Vec<UsedVariable>,
    /// Referências ausentes ou circulares, com campo e variável.
    pub errors: Vec<String>,
    pub auth: EffectiveAuth,
    pub upload: Option<UploadPreview>,
    pub graphql: Option<GraphQlPreview>,
    /// Cabeçalhos que coleção e pastas acrescentam, com a origem de cada um.
    pub headers: Vec<InheritedView>,
}

/// Cabeçalho herdado de coleção ou pasta, como a janela o mostra.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InheritedView {
    pub name: String,
    /// Valor como a coleção ou pasta o escreve, mascarado se o nome for de credencial.
    pub value: String,
    /// Coleção ou pasta que o define, em texto.
    pub origin: String,
    /// Para o botão que leva até a coleção ou pasta.
    pub node: Option<NodeRef>,
    pub state: HeaderState,
}

/// Consulta e variáveis GraphQL como o envio as manda, com os valores mascarados.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphQlPreview {
    pub query: String,
    /// JSON indentado quando as variáveis são um objeto; senão, o texto como ficou.
    pub variables: String,
}

/// Monta a prévia com os valores mascarados. As variáveis seguem a regra JSON do envio, com as
/// definições cruas mascaradas (`definitions`), para `{{faker.…}}` e referências fora de aspas
/// saírem como no corpo JSON comum. Se a resolução falhar (ciclo ou limite), cai no texto
/// resolvido com `masked`. Chaves de nome sensível saem mascaradas, como em Detalhes.
/// Um segredo ou uma variável não resolvida fora de aspas deixa o texto sem ser JSON: aí ele sai
/// como ficou, sem mascarar as chaves.
fn graphql_preview(
    graphql: &GraphQl,
    masked: &HashMap<String, String>,
    definitions: &HashMap<String, String>,
) -> GraphQlPreview {
    let lookup = |name: &str| masked.get(name).map(String::as_str);
    let query = resolve_template(&graphql.query, lookup).0;
    let variables = if graphql.variables.trim().is_empty() {
        "{}".to_owned()
    } else {
        match resolve_json_preview(&graphql.variables, |name| {
            definitions
                .get_key_value(name)
                .map(|(key, value)| (key.as_str(), value.as_str()))
        }) {
            // Ausentes ficam como `{{nome}}` no texto; a inspeção já as aponta como erro.
            Ok((resolved, _missing)) => resolved,
            Err(_) => resolve_template(&graphql.variables, lookup).0,
        }
    };
    let variables = match serde_json::from_str::<serde_json::Value>(&variables) {
        Ok(mut value @ serde_json::Value::Object(_)) => {
            mask_sensitive_keys(&mut value);
            serde_json::to_string_pretty(&value).unwrap_or(variables)
        }
        _ => variables,
    };
    GraphQlPreview { query, variables }
}

/// Troca por `••••` o valor das chaves de nome sensível, em qualquer nível do objeto.
fn mask_sensitive_keys(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            for (key, item) in fields.iter_mut() {
                let empty = item.is_null() || item.as_str() == Some("");
                if sensitive_name(key) && !empty {
                    *item = serde_json::Value::String(MASK.to_owned());
                } else {
                    mask_sensitive_keys(item);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(mask_sensitive_keys),
        _ => {}
    }
}

/// Os escopos de uma requisição, como estão na tela.
#[derive(Clone)]
pub struct Scopes {
    /// Uma coleção sem requisições e o ambiente ativo.
    pub(super) workspace: Workspace,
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
                headers: collection.headers.clone(),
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
                headers: String::new(),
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
    pub(super) fn edited_scopes(
        &self,
        edit: &Edit,
        screen: &Screen,
    ) -> Result<(Scopes, Request), String> {
        let request = self.edited(edit)?;
        let scopes = self.scopes(
            edit.slot,
            edit.collection_id.as_deref(),
            edit.base.as_ref(),
            screen,
        )?;
        Ok((scopes, request))
    }

    /// Monta o que será enviado. O que o formulário não representa não é enviado.
    pub fn outgoing(&self, edit: &Edit, screen: &Screen) -> Result<Outgoing, SendError> {
        let (scopes, request) = self
            .edited_scopes(edit, screen)
            .map_err(|detail| SendError {
                title: "Requisição não enviada",
                detail,
            })?;
        let (auth, auth_name, auth_value) = scopes.auth(&request);
        let mut effective = request.clone();
        effective.auth_value.clone_from(&auth_value);
        let secrets = scopes.secret_values(&effective);
        let workspace = scopes.with(request);
        if let Some(detail) = scopes.invalid_used(&workspace) {
            return Err(SendError {
                title: "Requisição não enviada",
                detail,
            });
        }
        Ok(Outgoing {
            workspace,
            auth,
            auth_name,
            auth_value,
            rows: edit.form.multipart.clone(),
            secrets,
        })
    }

    /// Prepara com um cofre falso e vazio: nenhum teste toca o cofre real.
    #[cfg(test)]
    pub fn prepare(&self, edit: &Edit, screen: &Screen) -> Result<Prepared, SendError> {
        use myhttp_secrets::{MapEnv, MemorySecretStore, SecretResolver};

        let vault =
            SecretResolver::new(Box::new(MemorySecretStore::new()), Box::<MapEnv>::default());
        self.outgoing(edit, screen)?
            .prepare(|reference| vault.resolve(reference))
    }

    pub fn inspect(&self, edit: &Edit, screen: &Screen) -> Result<Inspected, String> {
        let (scopes, request) = self.edited_scopes(edit, screen)?;
        Ok(scopes.inspect(&request))
    }
}

pub(super) fn send_error(error: PrepareError) -> SendError {
    let title = match &error {
        PrepareError::Undefined { .. } => "Variável não definida",
        PrepareError::VariableCycle { .. } => "Referência circular",
        PrepareError::Url => "URL inválida",
        PrepareError::Header => "Cabeçalho inválido",
        PrepareError::Secret(_) => "Credencial indisponível",
        _ => "Requisição não enviada",
    };
    SendError {
        title,
        detail: error.to_string(),
    }
}

/// Os valores de credencial do que foi preparado, para o histórico e a tela Detalhes mascararem.
/// Marca como sensíveis os cabeçalhos com nome de credencial.
pub(super) fn collect_credentials(
    outgoing: &Outgoing,
    prepared: &mut PreparedRequest,
    secret: &mut impl FnMut(&str) -> Result<Option<String>, PrepareError>,
) -> Vec<String> {
    let kind = outgoing.auth.kind;
    let request = &outgoing.workspace.collections[0].requests[0];
    let mut credentials = Vec::new();
    let auth_query = match kind {
        AuthType::Basic | AuthType::ApiQuery => {
            let mut probe = blank(request);
            probe.url = "http://localhost/".to_owned();
            probe.body_type = BodyType::Text;
            let mut workspace = outgoing.workspace.clone();
            let collection = &mut workspace.collections[0];
            collection.requests = vec![probe];
            // Só o campo de autenticação é resolvido aqui: os cabeçalhos herdados ficam de fora,
            // para uma variável ausente neles não impedir a máscara nem ler o cofre à toa.
            collection.headers.clear();
            for folder in &mut collection.folders {
                folder.headers.clear();
            }
            let name = resolve_text(&mut workspace, outgoing.auth_name.clone(), &mut *secret);
            if kind == AuthType::Basic {
                credentials.extend(name);
                let value = outgoing.auth_value.clone();
                credentials.extend(resolve_text(&mut workspace, value, secret));
                None
            } else {
                name
            }
        }
        _ => None,
    };
    for (name, value) in &mut prepared.headers {
        let api_key = kind == AuthType::ApiHeader && value.is_sensitive();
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
    credentials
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
        upload: None,
        graphql: None,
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

    /// Como `with`, sem os cabeçalhos de coleção e pastas. Cada sondagem de campo os deixa de
    /// fora: eles têm as sondagens próprias, e um nome ausente neles não pode esconder as outras
    /// variáveis da requisição.
    fn without_inherited(&self, request: Request) -> Workspace {
        let mut workspace = self.with(request);
        let collection = &mut workspace.collections[0];
        collection.headers.clear();
        for folder in &mut collection.folders {
            folder.headers.clear();
        }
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

    fn secret_values(&self, request: &Request) -> Vec<String> {
        let mut probe = blank(request);
        probe.url = "http://localhost/".to_owned();
        probe.body_type = BodyType::Text;
        let mut probe = self.without_inherited(probe);
        self.sensitive(Some(request))
            .into_iter()
            // `faker` sem definição sorteia outro valor a cada resolução: não há segredo a guardar.
            .filter(|name| self.is_defined(name))
            .filter_map(|name| {
                resolve_text(&mut probe, format!("{{{{{name}}}}}"), |_: &str| Ok(None))
            })
            .filter(|value| !value.is_empty())
            .collect()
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
    pub(super) fn sensitive(&self, request: Option<&Request>) -> HashSet<String> {
        let collection = &self.workspace.collections[0];
        let mut names = self.secrets.clone();
        for (name, value) in self.definitions() {
            if sensitive_name(name) || from_vault(value) {
                names.insert(name.clone());
            }
        }
        let mut fields: Vec<&str> = collection
            .folders
            .iter()
            .map(|folder| folder.auth_value.as_str())
            .chain([collection.auth_value.as_str()])
            .collect();
        // Só resolve as variáveis se algum nome usar uma.
        let values = LazyCell::new(|| self.values(false, None));
        // Cabeçalhos de coleção e pastas valem para toda requisição, com ou sem uma aberta.
        let inherited = collection
            .headers
            .lines()
            .chain(
                collection
                    .folders
                    .iter()
                    .flat_map(|folder| folder.headers.lines()),
            )
            .filter_map(|line| line.split_once(':'));
        fields.extend(
            inherited
                .filter(|(name, _)| {
                    sensitive_header(name, |variable| values.get(variable).map(String::as_str))
                })
                .map(|(_, value)| value),
        );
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
            let upload_pairs = match &request.upload {
                Some(Upload::Multipart { fields }) => fields
                    .iter()
                    .filter_map(|field| match field {
                        UploadField::Text { name, value } => Some((name.as_str(), value.as_str())),
                        UploadField::File { .. } => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            fields.extend(
                pairs
                    .chain(upload_pairs)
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

    /// Todas as variáveis definidas nos escopos da requisição, na precedência do envio,
    /// com a origem vencedora e o valor mascarado quando for segredo.
    pub fn available(&self) -> Vec<UsedVariable> {
        self.available_matching(Some(&self.request), "")
    }

    /// Como `available`, mas só com os nomes que contêm o filtro e mascarando conforme a
    /// requisição informada, como ela está na tela. Os dados falsos vêm depois das variáveis.
    pub fn available_matching(&self, request: Option<&Request>, query: &str) -> Vec<UsedVariable> {
        let mut variables = self.user_variables(request, query);
        variables.extend(self.fake_suggestions(query));
        variables
    }

    /// Dados falsos que o texto digitado pede: `faker` pede todos, e um trecho do nome pede os
    /// que o contêm. Nome definido pelo usuário não aparece de novo, pois ele vence.
    fn fake_suggestions(&self, query: &str) -> Vec<UsedVariable> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        fake_examples()
            // O texto casa com o começo de `faker.` ou com um trecho do nome da chave, não com
            // as letras de `faker`, que bateriam em quase qualquer busca de uma letra.
            .filter(|(name, _)| {
                let key = &name[FAKE_PREFIX.len()..];
                (name.starts_with(&query) || key.contains(&query)) && !self.is_defined(name)
            })
            .map(|(name, example)| UsedVariable {
                name,
                value: example.to_owned(),
                sensitive: false,
                origin: FAKE_ORIGIN.to_owned(),
                overrides: Vec::new(),
            })
            .collect()
    }

    /// Se algum escopo define o nome exatamente como a requisição o usaria.
    fn is_defined(&self, name: &str) -> bool {
        self.definitions().any(|(other, _)| other.as_str() == name)
    }

    /// Variáveis definidas nos escopos que contêm o filtro, sem os dados falsos.
    fn user_variables(&self, request: Option<&Request>, query: &str) -> Vec<UsedVariable> {
        let query = query.trim().to_lowercase();
        let mut names: Vec<&str> = self
            .definitions()
            .map(|(name, _)| name.as_str())
            .filter(|name| {
                !name.is_empty()
                    && is_variable_name(name)
                    && (query.is_empty() || name.to_lowercase().contains(&query))
            })
            .collect();
        names.sort_unstable();
        names.dedup();
        if names.is_empty() {
            return Vec::new();
        }
        let effective = request.map(|request| {
            let mut effective = request.clone();
            let (_, _, auth_value) = self.auth(request);
            effective.auth_value = auth_value;
            effective
        });
        let masked = self.values_for(true, effective.as_ref(), Some(&names));
        let sensitive = self.sensitive(effective.as_ref());
        let mut origins = self.origins(&names);
        names
            .into_iter()
            .filter_map(|name| {
                let (origin, overrides) = origins.remove(name)?;
                Some(UsedVariable {
                    name: name.to_owned(),
                    value: masked.get(name).cloned().unwrap_or_default(),
                    sensitive: sensitive.contains(name),
                    origin,
                    overrides,
                })
            })
            .collect()
    }

    /// Variáveis para a lista de uma aba de requisição. Sem requisição montada (`None`),
    /// nenhum valor aparece: nomes e origens continuam, e a requisição salva não entra.
    pub fn available_for_screen(
        &self,
        request: Option<&Request>,
        query: &str,
    ) -> Vec<UsedVariable> {
        match request {
            Some(request) => self.available_matching(Some(request), query),
            None => {
                // Sem requisição, os valores das variáveis ficam ocultos; os exemplos não são segredo.
                let mut variables: Vec<UsedVariable> = self
                    .user_variables(None, query)
                    .into_iter()
                    .map(|variable| UsedVariable {
                        value: MASK.to_owned(),
                        sensitive: true,
                        ..variable
                    })
                    .collect();
                variables.extend(self.fake_suggestions(query));
                variables
            }
        }
    }

    /// Sonda cada nome sozinho e lê a definição de quem o acha para a requisição. Um nome que só
    /// existe fora do caminho dela (pasta irmã ou filha) é recusado pelo núcleo, e só a sonda
    /// dele some: os outros continuam. Os valores são neutralizados para que uma referência
    /// ausente ou circular não esconda quem vence.
    fn winners<T>(
        &self,
        names: &[&str],
        read: impl Fn(&str, &[Scope<'_>]) -> Option<T>,
    ) -> HashMap<String, T> {
        let mut scopes = self.clone();
        for variables in scopes.variable_maps() {
            for value in variables.values_mut() {
                *value = "x".to_owned();
            }
        }
        let mut probe = blank(&scopes.request);
        probe.url = "http://localhost/".to_owned();
        probe.body_type = BodyType::Text;
        let mut workspace = scopes.without_inherited(probe);
        let mut found = HashMap::new();
        for name in names {
            workspace.collections[0].requests[0].body = format!("{{{{{name}}}}}");
            let Ok(inspection) = workspace.inspect(PREVIEW_ID) else {
                continue;
            };
            // A sonda tem uma única referência: a única entrada, se houver, é esse nome.
            let Some((&name, definitions)) = inspection.variables.iter().next() else {
                continue;
            };
            if let Some(value) = read(name, definitions.as_slice()) {
                found.insert(name.to_owned(), value);
            }
        }
        found
    }

    /// Precedência e origens de cada nome, para a lista de variáveis.
    fn origins(&self, names: &[&str]) -> HashMap<String, (String, Vec<String>)> {
        self.winners(names, |_, definitions| {
            let (&winner, others) = definitions.split_first()?;
            Some((
                self.label(winner).0,
                others.iter().map(|&scope| self.label(scope).0).collect(),
            ))
        })
    }

    /// Valor final de cada variável que resolve, para destacar e prever o texto na tela.
    pub fn values(&self, masked: bool, request: Option<&Request>) -> HashMap<String, String> {
        self.values_for(masked, request, None)
    }

    /// Como `values`, mas resolvendo só os nomes pedidos quando há um filtro.
    fn values_for(
        &self,
        masked: bool,
        request: Option<&Request>,
        only: Option<&[&str]>,
    ) -> HashMap<String, String> {
        let mut scopes = self.clone();
        let sensitive = if masked {
            self.sensitive(request)
        } else {
            HashSet::new()
        };
        for variables in scopes.variable_maps() {
            for (name, value) in variables {
                // A prévia nunca lê o cofre, nem quando mostra os valores.
                if from_vault(value) {
                    *value = FROM_VAULT.to_owned();
                } else if sensitive.contains(name) {
                    *value = MASK.to_owned();
                }
            }
        }
        let names: HashSet<String> = match only {
            Some(only) => only.iter().map(|name| (*name).to_owned()).collect(),
            None => scopes.definitions().map(|(name, _)| name.clone()).collect(),
        };
        // O corpo de texto é o único campo que o núcleo devolve sem codificar.
        let mut probe = blank(&scopes.request);
        probe.url = "http://localhost/".to_owned();
        probe.body_type = BodyType::Text;
        let mut workspace = scopes.without_inherited(probe);
        names
            .into_iter()
            .filter_map(|name| {
                let text = format!("{{{{{name}}}}}");
                let value = resolve_text(&mut workspace, text, |_| Ok(None))?;
                Some((name, value))
            })
            .collect()
    }

    /// Definições cruas vencedoras de cada variável, com a precedência do núcleo, para o aviso
    /// de JSON resolver as referências. Quem vem do cofre fica trocado por `FROM_VAULT`.
    pub fn raw_definitions(&self) -> HashMap<String, String> {
        self.raw_winners(true)
    }

    /// Como `raw_definitions`, mas com o valor de cada nome sensível trocado por `MASK`, para a
    /// prévia resolver JSON sem mostrar segredo. Quem vem do cofre continua `FROM_VAULT`.
    fn masked_definitions(&self, sensitive: &HashSet<String>) -> HashMap<String, String> {
        let mut raw = self.raw_winners(true);
        for (name, value) in &mut raw {
            if sensitive.contains(name) && value != FROM_VAULT {
                *value = MASK.to_owned();
            }
        }
        raw
    }

    /// Definições vencedoras cruas, em ordem de nome, como o script as lê: a referência do
    /// cofre fica como está, para o script gravá-la de volta só se quiser.
    pub fn script_env(&self) -> Vec<(String, String)> {
        let mut rows: Vec<(String, String)> = self.raw_winners(false).into_iter().collect();
        rows.sort();
        rows
    }

    /// Nomes em `names` que a requisição, a pasta ou a coleção definem e que vencem o ambiente.
    /// Pela precedência do núcleo, só a requisição vence o ambiente.
    pub fn shadowed(&self, names: &[&str]) -> Vec<String> {
        let mut found: Vec<String> = self
            .winners(names, |_, definitions| match definitions.first() {
                Some(Scope::Environment(_)) | None => None,
                Some(_) => Some(()),
            })
            .into_keys()
            .collect();
        found.sort();
        found
    }

    /// `show_vault` troca a referência do cofre por `FROM_VAULT`, que só serve para mostrar.
    fn raw_winners(&self, show_vault: bool) -> HashMap<String, String> {
        let names: BTreeSet<&str> = self
            .definitions()
            .map(|(name, _)| name.as_str())
            .filter(|name| !name.is_empty())
            .collect();
        let names: Vec<&str> = names.into_iter().collect();
        self.winners(&names, |name, definitions| {
            let winner = *definitions.first()?;
            let value = match winner {
                Scope::Collection(_) => self.workspace.collections[0].variables.get(name)?,
                Scope::Folder(folder) => self.workspace.collections[0]
                    .folders
                    .iter()
                    .find(|item| item.path == folder.path)?
                    .variables
                    .get(name)?,
                Scope::Environment(environment) => self
                    .workspace
                    .environments
                    .iter()
                    .find(|item| item.id == environment.id)?
                    .variables
                    .get(name)?,
                Scope::Request(_) => self.request.variables.get(name)?,
            };
            Some(if show_vault && from_vault(value) {
                FROM_VAULT.to_owned()
            } else {
                value.clone()
            })
        })
    }

    /// Cabeçalhos herdados da requisição, na ordem do envio, com a origem. Não resolve valores:
    /// uma variável que falta não esconde a lista.
    pub fn inherited(&self, request: &Request) -> Vec<InheritedView> {
        let workspace = self.with(request.clone());
        let Ok(headers) = workspace.inherited_headers(PREVIEW_ID) else {
            return Vec::new();
        };
        headers
            .into_iter()
            .map(|header| {
                let (origin, node) = self.label(header.scope);
                let masked = !header.value.is_empty() && sensitive_header(header.name, |_| None);
                InheritedView {
                    name: header.name.to_owned(),
                    value: if masked {
                        MASK.to_owned()
                    } else {
                        header.value.to_owned()
                    },
                    origin,
                    node,
                    state: header.state,
                }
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
        // Sem textos, a regra aparece mesmo que eles citem uma variável ausente. Os cabeçalhos
        // herdados também saem: uma variável ausente neles não pode esconder a regra.
        let collection = &mut workspace.collections[0];
        collection.auth_name.clear();
        collection.auth_value.clear();
        collection.headers.clear();
        for folder in &mut collection.folders {
            folder.auth_name.clear();
            folder.auth_value.clear();
            folder.headers.clear();
        }
        let mut auth = EffectiveAuth {
            kind: AuthType::None,
            origin: "nenhum escopo define uma regra".to_owned(),
            node: None,
            from_vault: false,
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
        auth.from_vault = match auth.kind {
            AuthType::None | AuthType::Inherit => false,
            AuthType::Bearer => from_vault(&value),
            _ => from_vault(&name) || from_vault(&value),
        };
        (auth, name, value)
    }

    /// Regra em vigor quando a requisição usa o tipo dado, mesmo que o resto do
    /// formulário não possa ser gravado. Os textos da própria requisição são os de
    /// `edited`; sem ela, ficam vazios, para não descrever o que já saiu da tela.
    pub fn rule(&self, kind: AuthType, edited: Option<&Request>) -> EffectiveAuth {
        let mut request = self.request.clone();
        request.auth_type = kind;
        (request.auth_name, request.auth_value) = edited.map_or_else(Default::default, |edited| {
            (edited.auth_name.clone(), edited.auth_value.clone())
        });
        self.auth(&request).0
    }

    /// Um campo e uma referência por vez: o núcleo para no primeiro erro, e assim todas as
    /// variáveis e todos os erros aparecem, com o campo certo.
    pub fn inspect(&self, request: &Request) -> Inspected {
        let (auth, auth_name, auth_value) = self.auth(request);
        let mut probes = Vec::new();
        let mut fakes = BTreeSet::new();
        let mut field = |text: &str, set: &dyn Fn(&mut Request, String)| {
            for name in references(text) {
                if fake_key(name).is_some() {
                    fakes.insert(name.to_owned());
                }
                let mut probe = blank(request);
                set(&mut probe, format!("{{{{{name}}}}}"));
                probes.push(probe);
            }
        };
        field(&request.url, &|probe, reference| probe.url = reference);
        for (index, line) in active_lines(&request.headers) {
            field(line, &|probe, reference| {
                probe.headers = format!("{}h:{reference}", "\n".repeat(index));
            });
        }
        for (index, line) in active_lines(&request.params) {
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
                for (index, line) in active_lines(&request.body) {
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
        // A consulta e as variáveis são sondadas separadamente, como os demais textos do corpo.
        if let Some(graphql) = &request.graphql {
            field(&graphql.query, &|probe, reference| {
                probe.graphql = Some(GraphQl {
                    query: reference,
                    ..GraphQl::default()
                });
            });
            field(&graphql.variables, &|probe, reference| {
                probe.graphql = Some(GraphQl {
                    variables: reference,
                    ..GraphQl::default()
                });
            });
        }
        if let Some(upload) = &request.upload {
            match upload {
                Upload::File { path } => {
                    field(path, &|probe, reference| {
                        probe.body_type = BodyType::None;
                        probe.upload = Some(Upload::File { path: reference });
                    });
                }
                Upload::Multipart { fields } => {
                    let pad = |index: usize, item: UploadField| {
                        let mut padded = vec![
                            UploadField::Text {
                                name: String::new(),
                                value: String::new(),
                            };
                            index
                        ];
                        padded.push(item);
                        Upload::Multipart { fields: padded }
                    };
                    for (index, item) in fields.iter().enumerate() {
                        match item {
                            UploadField::Text { name, value } => {
                                field(name, &|probe, reference| {
                                    probe.body_type = BodyType::None;
                                    probe.upload = Some(pad(
                                        index,
                                        UploadField::Text {
                                            name: reference,
                                            value: String::new(),
                                        },
                                    ));
                                });
                                field(value, &|probe, reference| {
                                    probe.body_type = BodyType::None;
                                    probe.upload = Some(pad(
                                        index,
                                        UploadField::Text {
                                            name: String::new(),
                                            value: reference,
                                        },
                                    ));
                                });
                            }
                            UploadField::File {
                                name,
                                path,
                                file_name,
                                content_type,
                            } => {
                                let probe_file = |probe: &mut Request, item: UploadField| {
                                    probe.body_type = BodyType::None;
                                    probe.upload = Some(pad(index, item));
                                };
                                field(name, &|probe, reference| {
                                    probe_file(
                                        probe,
                                        UploadField::File {
                                            name: reference,
                                            path: String::new(),
                                            file_name: None,
                                            content_type: None,
                                        },
                                    );
                                });
                                field(path, &|probe, reference| {
                                    probe_file(
                                        probe,
                                        UploadField::File {
                                            name: String::new(),
                                            path: reference,
                                            file_name: None,
                                            content_type: None,
                                        },
                                    );
                                });
                                if let Some(file_name) = file_name {
                                    field(file_name, &|probe, reference| {
                                        probe_file(
                                            probe,
                                            UploadField::File {
                                                name: String::new(),
                                                path: String::new(),
                                                file_name: Some(reference),
                                                content_type: None,
                                            },
                                        );
                                    });
                                }
                                if let Some(content_type) = content_type {
                                    field(content_type, &|probe, reference| {
                                        probe_file(
                                            probe,
                                            UploadField::File {
                                                name: String::new(),
                                                path: String::new(),
                                                file_name: None,
                                                content_type: Some(reference),
                                            },
                                        );
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        // Cada cabeçalho herdado ativo que o envio usa tem a sua sondagem: só a linha dele, no texto
        // da coleção ou da pasta de origem, com o mesmo número. Assim o erro sai com a linha e a
        // origem certas, e nenhum outro herdado esconde as variáveis dele. O herdado que a
        // autenticação em vigor substitui fica de fora, como no envio.
        let replaced_by_auth = match auth.kind {
            AuthType::Bearer | AuthType::Basic => Some("Authorization".to_owned()),
            AuthType::ApiHeader => Some(auth_name.clone()),
            _ => None,
        };
        let mut inherited_probes = Vec::new();
        for header in self
            .with(request.clone())
            .inherited_headers(PREVIEW_ID)
            .unwrap_or_default()
        {
            let target = match header.scope {
                Scope::Collection(_) => None,
                Scope::Folder(folder) => Some(folder.path.clone()),
                _ => continue,
            };
            let replaced = replaced_by_auth
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(header.name));
            if header.state != HeaderState::Active || replaced {
                continue;
            }
            let indent = "\n".repeat(header.line.saturating_sub(1));
            // Uma sonda por referência, no nome e no valor: uma ausente não esconde as outras da
            // mesma linha. A linha mantém o número, então o erro cita a linha certa.
            for reference in references(header.name).chain(references(header.value)) {
                if fake_key(reference).is_some() {
                    fakes.insert(reference.to_owned());
                }
                let text = format!("{indent}X: {{{{{reference}}}}}");
                let mut workspace = self.without_inherited(blank(request));
                let collection = &mut workspace.collections[0];
                match &target {
                    None => collection.headers = text,
                    Some(path) => {
                        if let Some(folder) = collection
                            .folders
                            .iter_mut()
                            .find(|folder| folder.path == *path)
                        {
                            folder.headers = text;
                        }
                    }
                }
                inherited_probes.push(workspace);
            }
        }

        let mut effective = request.clone();
        effective.auth_value.clone_from(&auth_value);
        let sensitive = self.sensitive(Some(&effective));
        let upload = request.upload.as_ref().map(|upload| {
            let values = with_fake_examples(self.values(false, None));
            let masked = with_fake_examples(self.values(true, Some(&effective)));
            build_upload_preview(upload, &values, &masked)
        });
        let mut variables = BTreeMap::new();
        let mut errors: Vec<String> = Vec::new();
        let mut jobs: Vec<Workspace> = probes
            .into_iter()
            .map(|probe| self.without_inherited(probe))
            .collect();
        jobs.extend(inherited_probes);
        for workspace in jobs {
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
                                value: if value.is_some_and(|value| from_vault(value)) {
                                    FROM_VAULT.to_owned()
                                } else if secret {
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
        // Dados falsos não têm definição; a prévia avisa que o valor muda a cada envio. Um nome que
        // o núcleo acha definido para esta requisição é variável do usuário, mesmo sem valor válido.
        let names: Vec<&str> = fakes.iter().map(String::as_str).collect();
        let defined = self.origins(&names);
        for name in fakes {
            if defined.contains_key(&name) {
                continue;
            }
            variables
                .entry(name.clone())
                .or_insert_with(|| UsedVariable {
                    name,
                    value: FAKE_CHANGES.to_owned(),
                    sensitive: false,
                    origin: FAKE_ORIGIN.to_owned(),
                    overrides: Vec::new(),
                });
        }
        let graphql = request.graphql.as_ref().map(|graphql| {
            let masked = with_fake_examples(self.values(true, Some(&effective)));
            let definitions = self.masked_definitions(&sensitive);
            graphql_preview(graphql, &masked, &definitions)
        });
        Inspected {
            variables: variables.into_values().collect(),
            errors,
            auth,
            upload,
            graphql,
            headers: self.inherited(request),
        }
    }
}

fn resolve_text(
    workspace: &mut Workspace,
    text: String,
    secret: impl FnMut(&str) -> Result<Option<String>, PrepareError>,
) -> Option<String> {
    workspace.collections[0].requests[0].body = text;
    let body = workspace
        .prepare_with_secrets(PREVIEW_ID, secret)
        .ok()?
        .body?;
    String::from_utf8(body).ok()
}
