//! Exportação de um workspace para o JSON v4 do Insomnia.
//!
//! Não remove credenciais: passe um workspace já limpo por
//! `myhttp_secrets::sanitize_workspace_for_export`.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use regex::Captures;
use serde_json::{Map, Value, json};

use crate::import::FOLDER_SEP;
use crate::pairs::read_pair_lines;
use crate::template::{BRACES, outside_tags};
use crate::workspace::{
    AuthType, BodyType, Collection, Folder, Request, Variables, Workspace, new_id,
};

const PLACEHOLDER_COLLECTION: &str = "myhttp";

#[derive(Clone, PartialEq)]
pub struct InsomniaExport {
    pub document: Value,
    /// O que o formato não representa. Nunca contém valores de campos.
    pub losses: Vec<ExportLoss>,
}

// O documento pode conter credenciais se o workspace não foi limpo antes.
impl fmt::Debug for InsomniaExport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InsomniaExport")
            .field("losses", &self.losses)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExportLoss {
    CollectionAuth,
    InheritedHeaders,
    RequestVariables,
    ActiveEnvironment,
    SharedEnvironments,
    PlaceholderCollection,
    ExtraFields,
    UrlCredentials,
    IncompatibleLines,
    InactiveBody,
    Upload,
    GraphQl,
    DuplicateFolders,
    VariableNames,
    VariablePrecedence,
    TemplateTags,
    Scripts,
}

impl fmt::Display for ExportLoss {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::CollectionAuth => {
                "Coleções não têm autenticação no formato: ela foi copiada para as pastas e requisições da raiz que a herdavam."
            }
            Self::InheritedHeaders => {
                "Cabeçalhos de coleções e pastas não são exportados: as requisições deixam de receber esses cabeçalhos."
            }
            Self::RequestVariables => "Variáveis de requisição não são exportadas.",
            Self::ActiveEnvironment => "A escolha do ambiente ativo não é exportada.",
            Self::SharedEnvironments => {
                "Os ambientes, globais no myhttp, foram colocados só na primeira coleção."
            }
            Self::PlaceholderCollection => {
                "Uma coleção vazia foi criada para conter os ambientes."
            }
            Self::ExtraFields => "Rascunhos e campos adicionais não são exportados.",
            Self::UrlCredentials => "Usuário e senha embutidos em URLs foram removidos.",
            Self::IncompatibleLines => {
                "Linhas sem nome ou separador em cabeçalhos, parâmetros ou formulários foram omitidas."
            }
            Self::InactiveBody => "O texto guardado em corpos do tipo Nenhum não é exportado.",
            Self::Upload => {
                "O campo upload (arquivo ou multipart) não é suportado e não foi exportado."
            }
            Self::GraphQl => "O corpo GraphQL não é exportado e ficou de fora.",
            Self::DuplicateFolders => "Pastas com o mesmo caminho foram unidas na primeira delas.",
            Self::VariableNames => "Há nomes de variáveis que o Insomnia não aceita.",
            Self::VariablePrecedence => {
                "Há variáveis definidas em pasta e em ambiente: no myhttp o ambiente vence; confira qual valor o Insomnia usa."
            }
            Self::TemplateTags => {
                "Há tags {% %}: o Insomnia as executa, ao contrário do myhttp. Revise antes de usar."
            }
            Self::Scripts => "Scripts de requisição não são exportados: ficaram de fora.",
        })
    }
}

pub fn export_insomnia(workspace: &Workspace) -> InsomniaExport {
    let mut export = Export::default();
    if !workspace.active_environment.is_empty() {
        export.lose(ExportLoss::ActiveEnvironment);
    }
    export.check_extra(&workspace.extra);
    let inherited_headers = workspace.collections.iter().any(|collection| {
        !collection.headers.is_empty()
            || collection
                .folders
                .iter()
                .any(|folder| !folder.headers.is_empty())
    });
    if inherited_headers {
        export.lose(ExportLoss::InheritedHeaders);
    }
    let shadowed = workspace
        .collections
        .iter()
        .flat_map(|collection| &collection.folders)
        .flat_map(|folder| folder.variables.keys())
        .any(|name| {
            workspace
                .environments
                .iter()
                .any(|environment| environment.variables.contains_key(name))
        });
    if shadowed {
        export.lose(ExportLoss::VariablePrecedence);
    }

    let mut first_base = None;
    for collection in &workspace.collections {
        let base = export.collection(collection);
        first_base.get_or_insert(base);
    }
    if !workspace.environments.is_empty() {
        let base = match first_base {
            Some(base) => base,
            None => {
                export.lose(ExportLoss::PlaceholderCollection);
                let root = export.workspace(PLACEHOLDER_COLLECTION);
                export.base_environment(&root, &Variables::new())
            }
        };
        if workspace.collections.len() > 1 {
            export.lose(ExportLoss::SharedEnvironments);
        }
        for (index, environment) in workspace.environments.iter().enumerate() {
            export.check_extra(&environment.extra);
            let data = export.variables(&environment.variables);
            export.resources.push(json!({
                "_id": resource_id("env"),
                "_type": "environment",
                "parentId": base,
                "name": environment.name,
                "data": data,
                "metaSortKey": index,
            }));
        }
    }

    InsomniaExport {
        document: json!({
            "_type": "export",
            "__export_format": 4,
            "__export_source": concat!("myhttp:", env!("CARGO_PKG_VERSION")),
            "resources": export.resources,
        }),
        losses: export.losses.into_iter().collect(),
    }
}

fn resource_id(prefix: &str) -> String {
    format!("{prefix}_{}", new_id())
}

/// Autenticação de um item, no formato de origem.
#[derive(Clone, Copy)]
struct Auth<'a> {
    kind: AuthType,
    name: &'a str,
    value: &'a str,
}

/// Uma pasta a exportar; as citadas só pelo caminho não têm declaração.
struct Node<'a> {
    path: String,
    parent: String,
    name: String,
    folder: Option<&'a Folder>,
}

#[derive(Default)]
struct Export {
    resources: Vec<Value>,
    losses: BTreeSet<ExportLoss>,
}

impl Export {
    fn lose(&mut self, loss: ExportLoss) {
        self.losses.insert(loss);
    }

    fn check_extra(&mut self, extra: &BTreeMap<String, Value>) {
        if !extra.is_empty() {
            self.lose(ExportLoss::ExtraFields);
        }
    }

    fn workspace(&mut self, name: &str) -> String {
        let id = resource_id("wrk");
        self.resources.push(json!({
            "_id": id,
            "_type": "workspace",
            "parentId": null,
            "name": name,
            "description": "",
            "scope": "collection",
        }));
        id
    }

    fn base_environment(&mut self, workspace: &str, variables: &Variables) -> String {
        let id = resource_id("env");
        let data = self.variables(variables);
        self.resources.push(json!({
            "_id": id,
            "_type": "environment",
            "parentId": workspace,
            "name": "Base Environment",
            "data": data,
        }));
        id
    }

    /// Devolve o ID do ambiente base da coleção.
    fn collection(&mut self, collection: &Collection) -> String {
        self.check_extra(&collection.extra);
        let root = self.workspace(&collection.name);
        let base = self.base_environment(&root, &collection.variables);

        // Na raiz, herdar significa usar a autenticação da coleção.
        let pushed =
            (!matches!(collection.auth_type, AuthType::Inherit | AuthType::None)).then(|| {
                self.lose(ExportLoss::CollectionAuth);
                Auth {
                    kind: collection.auth_type,
                    name: &collection.auth_name,
                    value: &collection.auth_value,
                }
            });
        let effective = |own: Auth<'_>, parent: &str| match pushed {
            Some(pushed) if parent.is_empty() && own.kind == AuthType::Inherit => {
                Self::auth(pushed)
            }
            _ => Self::auth(own),
        };

        let mut ids: BTreeMap<String, String> = BTreeMap::new();
        let mut position = 0_usize;
        for node in self.folder_nodes(collection) {
            let id = resource_id("fld");
            let parent_id = ids.get(&node.parent).unwrap_or(&root).clone();
            let own = match node.folder {
                Some(folder) => Auth {
                    kind: folder.auth_type,
                    name: &folder.auth_name,
                    value: &folder.auth_value,
                },
                None => Auth {
                    kind: AuthType::Inherit,
                    name: "",
                    value: "",
                },
            };
            let authentication = self.rewrite_strings(effective(own, &node.parent));
            let environment = match node.folder {
                Some(folder) => self.variables(&folder.variables),
                None => Value::Object(Map::new()),
            };
            self.resources.push(json!({
                "_id": id,
                "_type": "request_group",
                "parentId": parent_id,
                "name": node.name,
                "description": "",
                "environment": environment,
                "authentication": authentication,
                "metaSortKey": position,
            }));
            position += 1;
            ids.insert(node.path, id);
        }

        for request in &collection.requests {
            let own = Auth {
                kind: request.auth_type,
                name: &request.auth_name,
                value: &request.auth_value,
            };
            let authentication = effective(own, &request.folder);
            let parent_id = ids.get(&request.folder).unwrap_or(&root).clone();
            let resource = self.request(request, &parent_id, authentication, position);
            self.resources.push(resource);
            position += 1;
        }
        base
    }

    /// Pastas na ordem em que aparecem, sempre depois das que as contêm.
    fn folder_nodes<'a>(&mut self, collection: &'a Collection) -> Vec<Node<'a>> {
        let mut declared: BTreeMap<&str, &Folder> = BTreeMap::new();
        for folder in &collection.folders {
            self.check_extra(&folder.extra);
            // A primeira declaração vale, como no preparo do envio.
            match declared.entry(&folder.path) {
                Entry::Vacant(entry) => {
                    entry.insert(folder);
                }
                Entry::Occupied(_) => self.lose(ExportLoss::DuplicateFolders),
            }
        }

        let mut nodes = Vec::new();
        let mut seen = BTreeSet::new();
        let paths = collection
            .folders
            .iter()
            .map(|folder| folder.path.as_str())
            .chain(collection.requests.iter().map(|r| r.folder.as_str()));
        for path in paths.filter(|path| !path.is_empty()) {
            let mut parent = String::new();
            let ends = path
                .match_indices(FOLDER_SEP)
                .map(|(end, _)| end)
                .chain([path.len()]);
            let mut start = 0;
            for end in ends {
                let current = path[..end].to_owned();
                if !current.is_empty() && seen.insert(current.clone()) {
                    nodes.push(Node {
                        folder: declared.get(current.as_str()).copied(),
                        name: path.get(start..end).unwrap_or("").to_owned(),
                        parent: parent.clone(),
                        path: current.clone(),
                    });
                }
                parent = current;
                start = end + FOLDER_SEP.len();
            }
        }
        nodes
    }

    fn request(
        &mut self,
        request: &Request,
        parent_id: &str,
        authentication: Value,
        position: usize,
    ) -> Value {
        self.check_extra(&request.extra);
        if !request.variables.is_empty() {
            self.lose(ExportLoss::RequestVariables);
        }
        if !request.script_before.is_empty() || !request.script_after.is_empty() {
            self.lose(ExportLoss::Scripts);
        }
        if request.upload.is_some() {
            self.lose(ExportLoss::Upload);
        }
        if request.graphql.is_some() {
            self.lose(ExportLoss::GraphQl);
        }
        let url = self.without_user_info(&request.url);
        let url = self.text(&url);
        let headers = self.rows(&request.headers, ':');
        let parameters = self.rows(&request.params, '=');
        let body = match request.body_type {
            BodyType::None => {
                if !request.body.is_empty() {
                    self.lose(ExportLoss::InactiveBody);
                }
                json!({})
            }
            BodyType::Json => {
                json!({"mimeType": "application/json", "text": self.text(&request.body)})
            }
            BodyType::Text => json!({
                "mimeType": text_mime_type(&request.headers),
                "text": self.text(&request.body),
            }),
            BodyType::Form => json!({
                "mimeType": "application/x-www-form-urlencoded",
                "params": self.rows(&request.body, '='),
            }),
        };
        let authentication = self.rewrite_strings(authentication);
        json!({
            "_id": resource_id("req"),
            "_type": "request",
            "parentId": parent_id,
            "name": request.name,
            "description": "",
            "method": request.method,
            "url": url,
            "headers": headers,
            "parameters": parameters,
            "body": body,
            "authentication": authentication,
            "metaSortKey": position,
        })
    }

    /// Os valores ainda no formato de origem: `rewrite_strings` os converte.
    fn auth(auth: Auth<'_>) -> Value {
        match auth.kind {
            AuthType::Inherit => json!({}),
            AuthType::None => json!({"type": "none"}),
            AuthType::Bearer => json!({"type": "bearer", "token": auth.value}),
            AuthType::Basic => {
                json!({"type": "basic", "username": auth.name, "password": auth.value})
            }
            AuthType::ApiHeader | AuthType::ApiQuery => json!({
                "type": "apikey",
                "key": auth.name,
                "value": auth.value,
                "addTo": if auth.kind == AuthType::ApiQuery { "queryParams" } else { "header" },
            }),
        }
    }

    fn rewrite_strings(&mut self, mut auth: Value) -> Value {
        for (key, value) in auth.as_object_mut().into_iter().flatten() {
            if key != "type"
                && key != "addTo"
                && let Value::String(text) = value
            {
                *text = self.text(text);
            }
        }
        auth
    }

    /// `{{nome}}` vira `{{ _.nome }}`; o que não é nome de variável fica como está.
    fn text(&mut self, text: &str) -> String {
        if text.contains("{%") {
            self.lose(ExportLoss::TemplateTags);
        }
        outside_tags(text, |segment| {
            BRACES
                .replace_all(segment, |found: &Captures<'_>| {
                    insomnia_variable(found[1].trim()).unwrap_or_else(|| found[0].to_owned())
                })
                .into_owned()
        })
    }

    fn variables(&mut self, variables: &Variables) -> Value {
        let mut data = Map::new();
        for (name, value) in variables {
            if name.starts_with('$') || name.contains('.') {
                self.lose(ExportLoss::VariableNames);
            }
            data.insert(name.clone(), Value::String(self.text(value)));
        }
        Value::Object(data)
    }

    fn rows(&mut self, text: &str, separator: char) -> Vec<Value> {
        let mut rows = Vec::new();
        for line in read_pair_lines(text, separator) {
            // Desativada e sem `=` (como `# flag`): o nome é o texto da linha, sem valor.
            // `# =x` tem `=` na linha original e continua sem nome.
            let bare = separator == '='
                && !line.enabled
                && line.name.is_empty()
                && text
                    .lines()
                    .nth(line.number - 1)
                    .is_some_and(|raw| !raw.contains(separator));
            let (name, value) = if bare {
                (line.value.trim(), "")
            } else {
                (line.name, line.value)
            };
            if name.is_empty() {
                self.lose(ExportLoss::IncompatibleLines);
                continue;
            }
            let mut row = json!({"name": self.text(name), "value": self.text(value)});
            if !line.enabled {
                row["disabled"] = Value::Bool(true);
            }
            rows.push(row);
        }
        rows
    }

    fn without_user_info(&mut self, url: &str) -> String {
        let start = url.find("://").map_or(0, |scheme| scheme + 3);
        let end = url[start..]
            .find(['/', '?', '#'])
            .map_or(url.len(), |end| start + end);
        match url[start..end].rfind('@') {
            Some(at) => {
                self.lose(ExportLoss::UrlCredentials);
                format!("{}{}", &url[..start], &url[start + at + 1..])
            }
            None => url.to_owned(),
        }
    }
}

/// O tipo do corpo vem do cabeçalho, salvo quando mudaria a leitura do texto.
fn text_mime_type(headers: &str) -> &str {
    let declared = read_pair_lines(headers, ':')
        .find(|line| line.enabled && line.name.eq_ignore_ascii_case("content-type"))
        .map(|line| line.value.trim());
    let structured = [
        "application/json",
        "application/x-www-form-urlencoded",
        "multipart/form-data",
        "application/graphql",
        "application/octet-stream",
    ];
    match declared {
        Some(mime)
            if !mime.is_empty()
                && !mime.contains("{{")
                && !structured.iter().any(|known| {
                    mime.split(';')
                        .next()
                        .is_some_and(|essence| essence.trim().eq_ignore_ascii_case(known))
                }) =>
        {
            mime
        }
        _ => "text/plain",
    }
}

fn insomnia_variable(name: &str) -> Option<String> {
    // Já está na sintaxe do Insomnia, como `_.a.b` mantido na importação.
    if name.starts_with("_.") || name.starts_with("_[") {
        return None;
    }
    let identifier = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if identifier {
        return Some(format!("{{{{ _.{name} }}}}"));
    }
    (!name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_-. $".contains(c)))
    .then(|| format!("{{{{ _['{name}'] }}}}"))
}
