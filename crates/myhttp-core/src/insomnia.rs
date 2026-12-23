//! Importação da exportação JSON v4 do Insomnia.

use std::collections::{BTreeMap, BTreeSet};

use regex::Captures;
use serde_json::{Map, Value};
use thiserror::Error;

use crate::import::{
    Auth, FieldKind, FolderSlot, ImportIssue, ImportNote, ImportedItem, MAX_FOLDER_DEPTH,
    NoteScope, UNKNOWN, Walk, add_content_type, commented_script, is_disabled, is_truthy,
    join_path, non_empty_str, pair_lines, replace_path_variable, safe_label, value_text,
};
use crate::secret_refs::neutralize_items;
use crate::template::{BRACES, outside_tags};
use crate::workspace::{
    AuthType, BodyType, Collection, Environment, Folder, Request, Variables, new_id,
};

const DEFAULT_COLLECTION: &str = "Coleção importada";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsomniaImport {
    /// Coleções seguidas dos ambientes; cada item serve à revisão de reimportação.
    pub items: Vec<ImportedItem>,
    /// Relatório por item, na ordem da árvore. Nunca contém valores de campos.
    pub notes: Vec<ImportNote>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InsomniaError {
    #[error("O arquivo não contém JSON válido. No Insomnia, exporte em JSON v4.")]
    InvalidJson,
    #[error("O formato YAML v5 do Insomnia não é suportado. Exporte os dados em JSON v4.")]
    Version5,
    #[error("Selecione uma exportação JSON v4 do Insomnia.")]
    UnsupportedFormat,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Workspace,
    Group,
    Request,
    Environment,
    Other,
}

struct Resource<'a> {
    map: &'a Map<String, Value>,
    kind: Kind,
    id: &'a str,
    parent: &'a str,
    sort: f64,
}

impl<'a> Resource<'a> {
    fn new(map: &'a Map<String, Value>) -> Self {
        let text = |key| map.get(key).and_then(Value::as_str).unwrap_or("");
        Self {
            map,
            kind: match text("_type") {
                "workspace" => Kind::Workspace,
                "request_group" => Kind::Group,
                "request" => Kind::Request,
                "environment" => Kind::Environment,
                _ => Kind::Other,
            },
            id: text("_id"),
            parent: text("parentId"),
            sort: map
                .get("metaSortKey")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
        }
    }

    fn name(&self) -> Option<&'a str> {
        non_empty_str(self.map.get("name"))
    }
}

/// Onde um item fica na árvore, pelo índice do recurso que o contém.
#[derive(Clone, Copy)]
enum Parent {
    Node(usize),
    Root(Option<ImportIssue>),
}

pub fn import_insomnia(bytes: &[u8]) -> Result<InsomniaImport, InsomniaError> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let data: Value = serde_json::from_slice(bytes).map_err(|_| {
        if String::from_utf8_lossy(bytes).contains("insomnia.rest/5") {
            InsomniaError::Version5
        } else {
            InsomniaError::InvalidJson
        }
    })?;
    if data
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.contains("insomnia.rest/5"))
    {
        return Err(InsomniaError::Version5);
    }
    if data.get("_type").and_then(Value::as_str) != Some("export")
        || data.get("__export_format").and_then(Value::as_u64) != Some(4)
    {
        return Err(InsomniaError::UnsupportedFormat);
    }
    let entries = data
        .get("resources")
        .and_then(Value::as_array)
        .ok_or(InsomniaError::UnsupportedFormat)?;

    let mut notes = Vec::new();
    let mut resources = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        match entry.as_object() {
            Some(map) => resources.push(Resource::new(map)),
            None => notes.push(ImportNote {
                scope: NoteScope::Collection,
                path: format!("Sem nome (item {})", index + 1),
                issue: ImportIssue::InvalidItem,
            }),
        }
    }
    let mut import = import_resources(&resources, notes);
    neutralize_items(&mut import.items, &mut import.notes);
    Ok(import)
}

fn import_resources(resources: &[Resource<'_>], mut notes: Vec<ImportNote>) -> InsomniaImport {
    // Com `_id` repetido, o primeiro recebe os filhos; os demais não se perdem.
    let mut ids: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, resource) in resources.iter().enumerate() {
        if !resource.id.is_empty() {
            ids.entry(resource.id).or_insert(index);
        }
    }

    let (environments, environment_notes) = import_environments(resources, &ids);
    let shadowing: BTreeSet<&str> = environments
        .items
        .iter()
        .flat_map(|environment| environment.variables.keys().map(String::as_str))
        .collect();
    let children = build_tree(resources, &ids);

    let mut items = Vec::new();
    let mut collect = |name: &str, root: Option<usize>, notes: &mut Vec<ImportNote>| {
        let mut tree = Tree {
            resources,
            children: &children,
            shadowing: &shadowing,
            walk: Walk::default(),
        };
        if let Some(root) = root {
            tree.visit_children(Some(root), "", "", 0);
        }
        // Itens sem pai válido entram na primeira coleção.
        if items.is_empty() {
            tree.visit_children(None, "", "", 0);
        }
        notes.append(&mut tree.walk.notes);
        items.push(ImportedItem::Collection(Collection {
            headers: String::new(),
            id: new_id(),
            name: name.to_owned(),
            folders: tree.walk.folders,
            requests: tree.walk.requests,
            variables: root
                .and_then(|index| environments.bases.get(&index))
                .cloned()
                .unwrap_or_default(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            extra: Default::default(),
        }));
    };

    let mut workspaces = resources
        .iter()
        .enumerate()
        .filter(|(_, resource)| resource.kind == Kind::Workspace)
        .peekable();
    if workspaces.peek().is_none() && children.contains_key(&None) {
        collect(DEFAULT_COLLECTION, None, &mut notes);
    }
    for (index, resource) in workspaces {
        collect(
            resource.name().unwrap_or(DEFAULT_COLLECTION),
            Some(index),
            &mut notes,
        );
    }

    report_unsupported(resources, &mut notes);
    notes.extend(environment_notes);
    items.extend(
        environments
            .items
            .into_iter()
            .map(ImportedItem::Environment),
    );
    InsomniaImport { items, notes }
}

fn count_headers(map: &Map<String, Value>) -> usize {
    map.get("headers")
        .and_then(Value::as_array)
        .map_or(0, |headers| {
            headers
                .iter()
                .filter_map(Value::as_object)
                .filter(|header| {
                    !is_disabled(header) && non_empty_str(header.get("name")).is_some()
                })
                .count()
        })
}

/// Filhos de cada recurso (`None` para os que vão à raiz), com o aviso de quem foi movido.
type Children = BTreeMap<Option<usize>, Vec<(usize, Option<ImportIssue>)>>;

fn build_tree(resources: &[Resource<'_>], ids: &BTreeMap<&str, usize>) -> Children {
    let mut parents: Vec<Parent> = resources
        .iter()
        .map(|resource| match ids.get(resource.parent) {
            Some(&parent) if matches!(resources[parent].kind, Kind::Workspace | Kind::Group) => {
                Parent::Node(parent)
            }
            _ => Parent::Root(Some(ImportIssue::MissingParent)),
        })
        .collect();

    // Cada ciclo é cortado uma vez, num item que faz parte dele.
    let mut visited = vec![false; resources.len()];
    let mut on_path = vec![false; resources.len()];
    for start in 0..resources.len() {
        let mut path = Vec::new();
        let mut current = start;
        while resources[current].kind == Kind::Group && !visited[current] {
            visited[current] = true;
            on_path[current] = true;
            path.push(current);
            let Parent::Node(parent) = parents[current] else {
                break;
            };
            if on_path[parent] {
                parents[current] = Parent::Root(Some(ImportIssue::CircularParent));
                break;
            }
            current = parent;
        }
        for index in path {
            on_path[index] = false;
        }
    }

    let mut children = Children::new();
    for (index, resource) in resources.iter().enumerate() {
        if !matches!(resource.kind, Kind::Group | Kind::Request) {
            continue;
        }
        match parents[index] {
            Parent::Node(parent) => children
                .entry(Some(parent))
                .or_default()
                .push((index, None)),
            Parent::Root(issue) => children.entry(None).or_default().push((index, issue)),
        }
    }
    for siblings in children.values_mut() {
        siblings.sort_by(|a, b| {
            resources[a.0]
                .sort
                .total_cmp(&resources[b.0].sort)
                .then(a.0.cmp(&b.0))
        });
    }
    children
}

struct Tree<'a> {
    resources: &'a [Resource<'a>],
    children: &'a Children,
    shadowing: &'a BTreeSet<&'a str>,
    walk: Walk,
}

impl Tree<'_> {
    fn visit_children(&mut self, node: Option<usize>, path: &str, label: &str, depth: usize) {
        let (resources, children) = (self.resources, self.children);
        for (position, &(index, moved)) in children.get(&node).into_iter().flatten().enumerate() {
            let resource = &resources[index];
            let shown = match resource.name() {
                Some(name) => safe_label(name),
                None => format!("Sem nome (item {})", position + 1),
            };
            let shown = join_path(label, &shown);
            let issues = moved.into_iter().collect();
            if resource.kind == Kind::Group {
                self.visit_folder(index, path, label, &shown, depth, issues);
            } else {
                self.visit_request(resource, path, &shown, issues);
            }
        }
    }

    fn visit_folder(
        &mut self,
        index: usize,
        parent: &str,
        parent_label: &str,
        shown: &str,
        depth: usize,
        mut issues: Vec<ImportIssue>,
    ) {
        if depth >= MAX_FOLDER_DEPTH {
            issues.push(ImportIssue::TooDeep);
            self.walk.report(NoteScope::Folder, shown, issues);
            return;
        }
        let resource = &self.resources[index];
        let FolderSlot {
            path,
            label,
            renamed,
        } = self
            .walk
            .folder_slot(resource.name(), parent, parent_label, shown);
        if renamed {
            issues.push(ImportIssue::RenamedFolder);
        }
        if has_scripts(resource.map) {
            issues.push(ImportIssue::Scripts);
        }
        let headers = count_headers(resource.map);
        if headers > 0 {
            issues.push(ImportIssue::FolderHeaders(headers));
        }
        let mut template = Template::default();
        let variables =
            read_environment(resource.map.get("environment"), &mut template, &mut issues);
        let shadowed = variables
            .keys()
            .filter(|name| self.shadowing.contains(name.as_str()))
            .count();
        if shadowed > 0 {
            issues.push(ImportIssue::ShadowedVariables(shadowed));
        }
        let (auth_type, auth_name, auth_value) = read_auth(
            resource.map.get("authentication"),
            &mut template,
            &mut issues,
        );
        template.report(&mut issues);
        self.walk.report(NoteScope::Folder, &label, issues);
        self.walk.folders.push(Folder {
            headers: String::new(),
            id: new_id(),
            path: path.clone(),
            variables,
            auth_type,
            auth_name,
            auth_value,
            extra: Default::default(),
        });
        self.visit_children(Some(index), &path, &label, depth + 1);
    }

    fn visit_request(
        &mut self,
        resource: &Resource<'_>,
        folder: &str,
        label: &str,
        mut issues: Vec<ImportIssue>,
    ) {
        let request = resource.map;
        let script_before = script_text(request, "preRequestScript");
        let script_after = script_text(request, "afterResponseScript");
        if !script_before.is_empty() || !script_after.is_empty() {
            issues.push(ImportIssue::DisabledScripts);
        }
        let mut template = Template::default();
        let mut url = template.rewrite(request.get("url").and_then(Value::as_str).unwrap_or(""));
        for parameter in request
            .get("pathParameters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
        {
            if let Some(name) = non_empty_str(parameter.get("name")) {
                let value = template.rewrite(&value_text(parameter.get("value")));
                url = replace_path_variable(&url, name, &value);
            }
        }
        let mut headers = pair_lines(
            template.rows(request.get("headers")).as_ref(),
            "name",
            ':',
            FieldKind::Headers,
            &mut issues,
        );
        let params = pair_lines(
            template.rows(request.get("parameters")).as_ref(),
            "name",
            '=',
            FieldKind::Params,
            &mut issues,
        );
        let (body_type, body, content_type) =
            read_body(request.get("body"), &mut template, &mut issues);
        if let Some(content_type) = content_type {
            add_content_type(&mut headers, &content_type);
        }
        let (auth_type, auth_name, auth_value) =
            read_auth(request.get("authentication"), &mut template, &mut issues);
        template.report(&mut issues);
        self.walk.report(NoteScope::Request, label, issues);
        self.walk.requests.push(Request {
            disabled_inherited_headers: Vec::new(),
            id: new_id(),
            name: resource.name().unwrap_or("Sem nome").to_owned(),
            method: non_empty_str(request.get("method"))
                .unwrap_or("GET")
                .to_owned(),
            url,
            headers,
            params,
            body_type,
            body,
            upload: None,
            graphql: None,
            auth_type,
            auth_name,
            auth_value,
            folder: folder.to_owned(),
            variables: Variables::new(),
            script_before: commented_script(&script_before),
            script_after: commented_script(&script_after),
            extra: Default::default(),
        });
    }
}

fn has_scripts(map: &Map<String, Value>) -> bool {
    ["preRequestScript", "afterResponseScript"]
        .into_iter()
        .any(|key| !script_text(map, key).is_empty())
}

/// Código de um script do Insomnia; só espaços contam como vazio.
fn script_text(map: &Map<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(Value::as_str)
        .filter(|script| !script.trim().is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// O que um item usa de modelo e o myhttp não interpreta.
#[derive(Default)]
struct Template {
    tags: bool,
    expressions: bool,
}

impl Template {
    /// `{{ _.nome }}`, `{{ _['nome'] }}` e `{{ nome }}` viram `{{nome}}`.
    fn rewrite(&mut self, text: &str) -> String {
        self.tags |= text.contains("{%");
        outside_tags(text, |segment| {
            BRACES
                .replace_all(segment, |found: &Captures<'_>| {
                    match variable_name(found[1].trim()) {
                        Some(name) => format!("{{{{{name}}}}}"),
                        None => {
                            self.expressions = true;
                            found[0].to_owned()
                        }
                    }
                })
                .into_owned()
        })
    }

    /// Copia linhas `name`/`value` com os modelos convertidos, inclusive as desativadas.
    fn rows(&mut self, rows: Option<&Value>) -> Option<Value> {
        let mut rows = rows?.clone();
        for row in rows.as_array_mut().into_iter().flatten() {
            let Some(row) = row.as_object_mut() else {
                continue;
            };
            for key in ["name", "value"] {
                if let Some(Value::String(text)) = row.get_mut(key) {
                    *text = self.rewrite(text);
                }
            }
        }
        Some(rows)
    }

    fn report(self, issues: &mut Vec<ImportIssue>) {
        if self.tags {
            issues.push(ImportIssue::TemplateTag);
        }
        if self.expressions {
            issues.push(ImportIssue::TemplateExpression);
        }
    }
}

/// Filtros, chamadas e caminhos aninhados não são nomes de variável.
fn variable_name(expression: &str) -> Option<&str> {
    let bracketed = expression
        .strip_prefix("_[")
        .and_then(|rest| rest.strip_suffix(']'));
    if let Some(quoted) = bracketed {
        return ['\'', '"']
            .into_iter()
            .find_map(|quote| quoted.strip_prefix(quote)?.strip_suffix(quote))
            .filter(|name| !name.is_empty() && !name.contains(['\'', '"']));
    }
    let name = expression.strip_prefix("_.").unwrap_or(expression);
    (!name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_-".contains(c)))
    .then_some(name)
}

fn read_environment(
    data: Option<&Value>,
    template: &mut Template,
    issues: &mut Vec<ImportIssue>,
) -> Variables {
    let data = match data {
        None | Some(Value::Null) => return Variables::new(),
        Some(Value::Object(data)) => data,
        Some(_) => {
            issues.push(ImportIssue::InvalidItem);
            return Variables::new();
        }
    };
    let mut converted = 0;
    let variables = data
        .iter()
        .map(|(name, value)| {
            let text = match value {
                Value::String(text) => template.rewrite(text),
                other => {
                    converted += 1;
                    value_text(Some(other))
                }
            };
            (name.clone(), text)
        })
        .collect();
    if converted > 0 {
        issues.push(ImportIssue::NonTextValues(converted));
    }
    variables
}

/// Sem `authentication` a regra é herdada; o que não tem suporte não herda outra credencial.
fn read_auth(auth: Option<&Value>, template: &mut Template, issues: &mut Vec<ImportIssue>) -> Auth {
    let none = |kind| (kind, String::new(), String::new());
    let auth = match auth {
        None | Some(Value::Null) => return none(AuthType::Inherit),
        Some(Value::Object(map)) if map.is_empty() => return none(AuthType::Inherit),
        Some(other) => other.as_object(),
    };
    let Some(auth) = auth else {
        issues.push(ImportIssue::UnsupportedAuth(UNKNOWN));
        return none(AuthType::None);
    };
    if is_truthy(auth.get("disabled"), false) {
        issues.push(ImportIssue::DisabledAuth);
        return none(AuthType::None);
    }
    let mut take = |key: &str| template.rewrite(&value_text(auth.get(key)));
    let unsupported = match non_empty_str(auth.get("type")).unwrap_or("") {
        "none" => return none(AuthType::None),
        "bearer" => match non_empty_str(auth.get("prefix")) {
            Some(prefix) if !prefix.eq_ignore_ascii_case("bearer") => {
                "bearer com prefixo personalizado"
            }
            _ => return (AuthType::Bearer, String::new(), take("token")),
        },
        "basic" => return (AuthType::Basic, take("username"), take("password")),
        "apikey" => {
            let mode = match non_empty_str(auth.get("addTo")) {
                None | Some("header") => Some(AuthType::ApiHeader),
                Some("queryParams") => Some(AuthType::ApiQuery),
                _ => None,
            };
            match mode {
                Some(mode) => return (mode, take("key"), take("value")),
                None => "apikey fora do cabeçalho e da URL",
            }
        }
        other => [
            "asap",
            "digest",
            "hawk",
            "iam",
            "jwt",
            "netrc",
            "ntlm",
            "oauth1",
            "oauth2",
            "singleToken",
        ]
        .into_iter()
        .find(|known| *known == other)
        .unwrap_or(UNKNOWN),
    };
    issues.push(ImportIssue::UnsupportedAuth(unsupported));
    none(AuthType::None)
}

/// Devolve o tipo, o conteúdo e o `Content-Type` que o núcleo não deduz do tipo.
fn read_body(
    value: Option<&Value>,
    template: &mut Template,
    issues: &mut Vec<ImportIssue>,
) -> (BodyType, String, Option<String>) {
    let empty = (BodyType::None, String::new(), None);
    let Some(body) = value.and_then(Value::as_object) else {
        return empty;
    };
    if body.is_empty() {
        return empty;
    }
    if is_truthy(body.get("disabled"), false) {
        issues.push(ImportIssue::DisabledBody);
        return empty;
    }
    let mime = body.get("mimeType").and_then(Value::as_str).unwrap_or("");
    let essence = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let text = body.get("text").and_then(Value::as_str);

    let unsupported = match essence.as_str() {
        "application/x-www-form-urlencoded" => {
            let fields = pair_lines(
                template.rows(body.get("params")).as_ref(),
                "name",
                '=',
                FieldKind::FormFields,
                issues,
            );
            return (BodyType::Form, fields, None);
        }
        "multipart/form-data" => {
            let has_file = body
                .get("params")
                .and_then(Value::as_array)
                .is_some_and(|fields| {
                    fields.iter().filter_map(Value::as_object).any(|field| {
                        !is_disabled(field) && non_empty_str(field.get("type")) == Some("file")
                    })
                });
            if has_file {
                "form-data com arquivo"
            } else {
                "form-data"
            }
        }
        "application/graphql" => "GraphQL",
        "application/octet-stream" => "binário",
        _ if non_empty_str(body.get("fileName")).is_some() => "binário",
        "application/json" => {
            return (BodyType::Json, template.rewrite(text.unwrap_or("")), None);
        }
        "" | "text/plain" => match text {
            Some(text) => return (BodyType::Text, template.rewrite(text), None),
            None => return empty,
        },
        // O tipo vira uma linha de cabeçalho: quebras de linha injetariam outras.
        _ => match text {
            Some(text) if !mime.contains(char::is_control) => {
                let content_type = Some(mime.to_owned());
                return (BodyType::Text, template.rewrite(text), content_type);
            }
            _ => UNKNOWN,
        },
    };
    issues.push(ImportIssue::UnsupportedBody(unsupported));
    empty
}

struct Environments {
    /// Variáveis do ambiente base, pelo índice do workspace que o contém.
    bases: BTreeMap<usize, Variables>,
    items: Vec<Environment>,
}

fn import_environments(
    resources: &[Resource<'_>],
    ids: &BTreeMap<&str, usize>,
) -> (Environments, Vec<ImportNote>) {
    let mut environments = Environments {
        bases: BTreeMap::new(),
        items: Vec::new(),
    };
    let mut notes = Vec::new();
    let mut names = BTreeSet::new();
    // Ambientes cuja cadeia de pais já se sabe onde termina.
    let mut ends: BTreeMap<usize, Option<ImportIssue>> = BTreeMap::new();

    for (index, resource) in resources.iter().enumerate() {
        if resource.kind != Kind::Environment {
            continue;
        }
        let original = resource.name().unwrap_or("Ambiente importado");
        let mut issues = Vec::new();
        let mut template = Template::default();
        let variables = read_environment(resource.map.get("data"), &mut template, &mut issues);
        template.report(&mut issues);

        let parent = ids.get(resource.parent).copied();
        match parent {
            Some(parent) if resources[parent].kind == Kind::Workspace => {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    environments.bases.entry(parent)
                {
                    entry.insert(variables);
                    notes.extend(issues.into_iter().map(|issue| ImportNote {
                        scope: NoteScope::Environment,
                        path: safe_label(original),
                        issue,
                    }));
                    continue;
                }
                issues.push(ImportIssue::ExtraBaseEnvironment);
            }
            _ => issues.extend(environment_chain_issue(index, resources, ids, &mut ends)),
        }

        let mut name = original.to_owned();
        let mut suffix = 2_usize;
        while !names.insert(name.clone()) {
            name = format!("{original} ({suffix})");
            suffix += 1;
        }
        if name != original {
            issues.push(ImportIssue::RenamedEnvironment);
        }
        notes.extend(issues.into_iter().map(|issue| ImportNote {
            scope: NoteScope::Environment,
            path: safe_label(&name),
            issue,
        }));
        environments.items.push(Environment {
            id: new_id(),
            name,
            variables,
            extra: Default::default(),
        });
    }
    (environments, notes)
}

/// Sobe pelos pais de um subambiente: a cadeia deve terminar num workspace.
fn environment_chain_issue(
    start: usize,
    resources: &[Resource<'_>],
    ids: &BTreeMap<&str, usize>,
    ends: &mut BTreeMap<usize, Option<ImportIssue>>,
) -> Option<ImportIssue> {
    let mut path = BTreeSet::new();
    let mut current = start;
    let issue = loop {
        if let Some(&known) = ends.get(&current) {
            break known;
        }
        if !path.insert(current) {
            break Some(ImportIssue::CircularParent);
        }
        match ids.get(resources[current].parent) {
            Some(&parent) if resources[parent].kind == Kind::Environment => current = parent,
            Some(&parent) if resources[parent].kind == Kind::Workspace => break None,
            _ => break Some(ImportIssue::MissingParent),
        }
    };
    ends.extend(path.into_iter().map(|index| (index, issue)));
    issue
}

/// Informa o que não tem equivalente. Recipientes vazios, sempre exportados, são omitidos.
fn report_unsupported(resources: &[Resource<'_>], notes: &mut Vec<ImportNote>) {
    for resource in resources {
        if resource.kind != Kind::Other {
            continue;
        }
        let kind = match resource.map.get("_type").and_then(Value::as_str) {
            Some("cookie_jar") if !is_truthy(resource.map.get("cookies"), false) => continue,
            Some("api_spec") if !is_truthy(resource.map.get("contents"), false) => continue,
            Some("cookie_jar") => "cookies",
            Some("api_spec") => "especificação de API",
            Some("grpc_request") => "gRPC",
            Some("websocket_request" | "websocket_payload") => "WebSocket",
            Some("proto_file" | "proto_directory") => "arquivo proto",
            Some("unit_test" | "unit_test_suite") => "testes",
            _ => UNKNOWN,
        };
        notes.push(ImportNote {
            scope: NoteScope::Collection,
            path: safe_label(resource.name().unwrap_or("Sem nome")),
            issue: ImportIssue::UnsupportedResource(kind),
        });
    }
}
