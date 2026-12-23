use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::{Map, Value};
use thiserror::Error;

use crate::pairs::{is_disabled_line, read_pair_lines, write_pair_line};
use crate::secret_refs::neutralize_items;
use crate::workspace::{
    AuthType, BodyType, Collection, Environment, Folder, Request, Variables, new_id,
};

pub(crate) const MAX_FOLDER_DEPTH: usize = 128;
pub(crate) const FOLDER_SEP: &str = " / ";
pub(crate) const UNKNOWN: &str = "tipo desconhecido";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportedItem {
    Collection(Collection),
    Environment(Environment),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmanImport {
    pub item: ImportedItem,
    /// Relatório por item, na ordem do arquivo. Nunca contém valores de campos.
    pub notes: Vec<ImportNote>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteScope {
    Collection,
    Folder,
    Request,
    Environment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Params,
    Headers,
    FormFields,
    Variables,
    PathVariables,
    Auth,
    Url,
    Body,
    Scripts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportIssue {
    /// Pasta ou coleção com script: não há onde guardá-lo.
    Scripts,
    /// Scripts da requisição foram guardados comentados, sem execução.
    DisabledScripts,
    /// O tipo vem de uma lista fixa; o texto do arquivo nunca é repetido.
    UnsupportedAuth(&'static str),
    UnsupportedBody(&'static str),
    DisabledBody,
    Examples(usize),
    Disabled(FieldKind, usize),
    IncompatibleFields(FieldKind, usize),
    RenamedFolder,
    InvalidItem,
    TooDeep,
    DisabledAuth,
    TemplateTag,
    TemplateExpression,
    NonTextValues(usize),
    MissingParent,
    CircularParent,
    FolderHeaders(usize),
    ShadowedVariables(usize),
    ExtraBaseEnvironment,
    RenamedEnvironment,
    UnsupportedResource(&'static str),
    SecretReference(FieldKind, usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportNote {
    pub scope: NoteScope,
    /// Nomes do item e das pastas, sem consulta, fragmento ou usuário de URLs.
    pub path: String,
    pub issue: ImportIssue,
}

impl fmt::Display for FieldKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Params => "parâmetros",
            Self::Headers => "cabeçalhos",
            Self::FormFields => "campos de formulário",
            Self::Variables => "variáveis",
            Self::PathVariables => "variáveis de caminho",
            Self::Auth => "autenticação",
            Self::Url => "URL",
            Self::Body => "corpo",
            Self::Scripts => "scripts",
        })
    }
}

impl fmt::Display for ImportIssue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scripts => formatter.write_str("Scripts não são importados nem executados."),
            Self::DisabledScripts => formatter.write_str(
                "Scripts importados desativados, como comentário: reescreva no formato do myhttp.",
            ),
            Self::UnsupportedAuth(kind) => write!(
                formatter,
                "Autenticação incompatível ({kind}): definida como Nenhuma, sem herdar outra credencial."
            ),
            Self::UnsupportedBody(mode) => write!(
                formatter,
                "Corpo incompatível ({mode}): a requisição foi importada sem o corpo."
            ),
            Self::DisabledBody => formatter.write_str("Corpo desativado foi omitido."),
            Self::Examples(count) => write!(
                formatter,
                "Exemplos de resposta salvos não são importados: {count}."
            ),
            Self::Disabled(field, count) => {
                write!(formatter, "Itens desativados omitidos em {field}: {count}.")
            }
            Self::IncompatibleFields(field, count) => write!(
                formatter,
                "Campo incompatível com a edição em linhas, omitido em {field}: {count}."
            ),
            Self::RenamedFolder => formatter
                .write_str("Pasta renomeada para não se confundir com outra nem criar subpasta."),
            Self::InvalidItem => formatter.write_str("Item sem formato reconhecido foi ignorado."),
            Self::TooDeep => {
                formatter.write_str("Pasta além do limite de profundidade: conteúdo ignorado.")
            }
            Self::DisabledAuth => formatter.write_str(
                "Autenticação desativada: definida como Nenhuma, sem herdar outra credencial.",
            ),
            Self::TemplateTag => {
                formatter.write_str("Tags {% %} não são executadas: ficaram como texto.")
            }
            Self::TemplateExpression => {
                formatter.write_str("Expressão de modelo sem suporte mantida como texto.")
            }
            Self::NonTextValues(count) => write!(
                formatter,
                "Valores de ambiente que não são texto simples foram convertidos em texto: {count}."
            ),
            Self::MissingParent => {
                formatter.write_str("Item com pai inexistente foi colocado na raiz.")
            }
            Self::CircularParent => {
                formatter.write_str("Item em referência circular foi colocado na raiz.")
            }
            Self::FolderHeaders(count) => {
                write!(
                    formatter,
                    "Cabeçalhos de pasta não são importados: {count}."
                )
            }
            Self::ShadowedVariables(count) => write!(
                formatter,
                "Variáveis também definidas em ambiente: no myhttp o ambiente vence a pasta: {count}."
            ),
            Self::ExtraBaseEnvironment => formatter
                .write_str("Outro ambiente base na mesma coleção foi importado como ambiente."),
            Self::RenamedEnvironment => {
                formatter.write_str("Ambiente renomeado para não se confundir com outro.")
            }
            Self::UnsupportedResource(kind) => {
                write!(formatter, "Recurso sem suporte ignorado ({kind}).")
            }
            Self::SecretReference(field, count) => write!(
                formatter,
                "Referências ao cofre vindas do arquivo removidas em {field}: {count}."
            ),
        }
    }
}

impl fmt::Display for ImportNote {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scope = match self.scope {
            NoteScope::Collection => "Coleção",
            NoteScope::Folder => "Pasta",
            NoteScope::Request => "Requisição",
            NoteScope::Environment => "Ambiente",
        };
        write!(formatter, "{scope} \"{}\": {}", self.path, self.issue)
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ImportError {
    #[error("O arquivo não contém JSON válido.")]
    InvalidJson,
    #[error("Selecione um objeto JSON exportado pelo Postman.")]
    NotObject,
    #[error("Selecione uma coleção ou um ambiente JSON do Postman.")]
    UnsupportedFormat,
}

pub fn import_postman(bytes: &[u8]) -> Result<PostmanImport, ImportError> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let data: Value = serde_json::from_slice(bytes).map_err(|_| ImportError::InvalidJson)?;
    import_postman_value(&data)
}

pub fn import_postman_value(data: &Value) -> Result<PostmanImport, ImportError> {
    let mut import = read_postman_value(data)?;
    neutralize_items(std::slice::from_mut(&mut import.item), &mut import.notes);
    Ok(import)
}

fn read_postman_value(data: &Value) -> Result<PostmanImport, ImportError> {
    let root = data.as_object().ok_or(ImportError::NotObject)?;
    let mut walk = Walk::default();
    let mut issues = Vec::new();

    let is_env_scope =
        root.get("_postman_variable_scope").and_then(Value::as_str) == Some("environment");
    let has_values_only = root.contains_key("values") && !root.contains_key("item");
    if (is_env_scope || has_values_only)
        && let Some(values) = root.get("values").and_then(Value::as_array)
    {
        let name = non_empty_str(root.get("name"))
            .unwrap_or("Ambiente importado")
            .to_string();
        let variables = variables_from_slice(values, FieldKind::Variables, &mut issues);
        walk.report(NoteScope::Environment, &safe_label(&name), issues);
        return Ok(PostmanImport {
            item: ImportedItem::Environment(Environment {
                id: new_id(),
                name,
                variables,
                extra: Default::default(),
            }),
            notes: walk.notes,
        });
    }

    if !root.get("item").is_some_and(Value::is_array) {
        return Err(ImportError::UnsupportedFormat);
    }

    let name = root
        .get("info")
        .and_then(Value::as_object)
        .and_then(|info| non_empty_str(info.get("name")))
        .unwrap_or("Coleção importada")
        .to_string();
    let scope = read_group_scope(root, &mut issues);
    walk.report(NoteScope::Collection, &safe_label(&name), issues);
    walk.visit_group(root, "", "", 0);

    Ok(PostmanImport {
        item: ImportedItem::Collection(Collection {
            headers: String::new(),
            auth_type: scope.auth.0,
            auth_name: scope.auth.1,
            auth_value: scope.auth.2,
            id: new_id(),
            name,
            folders: walk.folders,
            requests: walk.requests,
            variables: scope.variables,
            extra: Default::default(),
        }),
        notes: walk.notes,
    })
}

pub(crate) type Auth = (AuthType, String, String);

/// Regras que uma coleção ou pasta repassa aos itens que contém.
struct GroupScope {
    auth: Auth,
    variables: Variables,
}

fn read_group_scope(group: &Map<String, Value>, issues: &mut Vec<ImportIssue>) -> GroupScope {
    let scripts = postman_scripts(group.get("event"));
    if !scripts.before.is_empty() || !scripts.after.is_empty() || scripts.other {
        issues.push(ImportIssue::Scripts);
    }
    GroupScope {
        auth: read_auth(group.get("auth"), issues),
        variables: read_variables(group.get("variable"), issues),
    }
}

#[derive(Default)]
pub(crate) struct Walk {
    pub(crate) folders: Vec<Folder>,
    pub(crate) requests: Vec<Request>,
    pub(crate) notes: Vec<ImportNote>,
    paths: BTreeSet<String>,
}

/// Lugar de uma pasta importada entre as demais.
pub(crate) struct FolderSlot {
    pub(crate) path: String,
    pub(crate) label: String,
    pub(crate) renamed: bool,
}

impl Walk {
    pub(crate) fn report(&mut self, scope: NoteScope, path: &str, issues: Vec<ImportIssue>) {
        self.notes
            .extend(issues.into_iter().map(|issue| ImportNote {
                scope,
                path: path.to_owned(),
                issue,
            }));
    }

    /// `path` é o caminho gravado no workspace; `label`, o caminho mostrado no relatório.
    fn visit_group(&mut self, group: &Map<String, Value>, path: &str, label: &str, depth: usize) {
        let Some(items) = group.get("item").and_then(Value::as_array) else {
            self.report(NoteScope::Folder, label, vec![ImportIssue::InvalidItem]);
            return;
        };

        for (index, item_value) in items.iter().enumerate() {
            let item = item_value.as_object();
            let name = item.and_then(|item| non_empty_str(item.get("name")));
            let shown = match name {
                Some(name) => safe_label(name),
                None => format!("Sem nome (item {})", index + 1),
            };
            let shown = join_path(label, &shown);
            match item {
                Some(item) if item.contains_key("item") => {
                    self.visit_folder(item, name, path, label, &shown, depth);
                }
                Some(item) => self.visit_request(item, name, path, &shown),
                None => self.report(NoteScope::Request, &shown, vec![ImportIssue::InvalidItem]),
            }
        }
    }

    fn visit_folder(
        &mut self,
        item: &Map<String, Value>,
        name: Option<&str>,
        parent: &str,
        parent_label: &str,
        shown: &str,
        depth: usize,
    ) {
        if depth >= MAX_FOLDER_DEPTH {
            self.report(NoteScope::Folder, shown, vec![ImportIssue::TooDeep]);
            return;
        }
        let FolderSlot {
            path,
            label,
            renamed,
        } = self.folder_slot(name, parent, parent_label, shown);

        let mut issues = Vec::new();
        if renamed {
            issues.push(ImportIssue::RenamedFolder);
        }
        let scope = read_group_scope(item, &mut issues);
        self.report(NoteScope::Folder, &label, issues);
        self.folders.push(Folder {
            headers: String::new(),
            id: new_id(),
            path: path.clone(),
            variables: scope.variables,
            auth_type: scope.auth.0,
            auth_name: scope.auth.1,
            auth_value: scope.auth.2,
            extra: Default::default(),
        });
        self.visit_group(item, &path, &label, depth + 1);
    }

    /// Reserva o caminho de uma pasta nova, renomeando a que colidiria com outra.
    pub(crate) fn folder_slot(
        &mut self,
        name: Option<&str>,
        parent: &str,
        parent_label: &str,
        shown: &str,
    ) -> FolderSlot {
        // O caminho textual identifica a pasta: nomes que colidem trocariam credenciais.
        let original = name.unwrap_or("Sem nome").trim();
        let original = if original.is_empty() {
            "Sem nome"
        } else {
            original
        };
        let base = if format!(" {original} ").contains(FOLDER_SEP) {
            original
                .split('/')
                .map(str::trim)
                .collect::<Vec<_>>()
                .join("/")
        } else {
            original.to_owned()
        };
        let mut segment = base.clone();
        let mut suffix = 2_usize;
        while !self.paths.insert(join_path(parent, &segment)) {
            segment = format!("{base} ({suffix})");
            suffix += 1;
        }
        let path = join_path(parent, &segment);
        let renamed = segment != original;
        let label = if renamed {
            join_path(parent_label, &safe_label(&segment))
        } else {
            shown.to_owned()
        };
        FolderSlot {
            path,
            label,
            renamed,
        }
    }

    fn visit_request(
        &mut self,
        item: &Map<String, Value>,
        name: Option<&str>,
        folder: &str,
        label: &str,
    ) {
        let owned_request;
        let request = match item.get("request") {
            Some(Value::String(raw_url)) => {
                let mut map = Map::new();
                map.insert("url".to_string(), Value::String(raw_url.clone()));
                owned_request = map;
                &owned_request
            }
            Some(Value::Object(map)) => map,
            _ => {
                self.report(NoteScope::Request, label, vec![ImportIssue::InvalidItem]);
                return;
            }
        };

        let mut issues = Vec::new();
        let scripts = postman_scripts(item.get("event"));
        if !scripts.before.is_empty() || !scripts.after.is_empty() {
            issues.push(ImportIssue::DisabledScripts);
        }
        if scripts.other {
            issues.push(ImportIssue::Scripts);
        }
        let variables = read_variables(item.get("variable"), &mut issues);
        let (url, params) = extract_url_and_params(request.get("url"), &mut issues);
        let mut headers = match request.get("header") {
            Some(Value::String(raw_headers)) => string_headers(raw_headers, &mut issues),
            other => pair_lines(other, "key", ':', FieldKind::Headers, &mut issues),
        };
        let (body_type, body, content_type) = extract_body(request.get("body"), &mut issues);
        if let Some(content_type) = content_type {
            add_content_type(&mut headers, content_type);
        }
        let (auth_type, auth_name, auth_value) = read_auth(request.get("auth"), &mut issues);
        let method = non_empty_str(request.get("method"))
            .unwrap_or("GET")
            .to_string();
        if let Some(examples) = item.get("response").and_then(Value::as_array)
            && !examples.is_empty()
        {
            issues.push(ImportIssue::Examples(examples.len()));
        }
        self.report(NoteScope::Request, label, issues);

        self.requests.push(Request {
            disabled_inherited_headers: Vec::new(),
            variables,
            id: new_id(),
            name: name.unwrap_or("Sem nome").to_string(),
            method,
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
            script_before: commented_script(&scripts.before),
            script_after: commented_script(&scripts.after),
            extra: Default::default(),
        });
    }
}

/// Scripts de um `event` do Postman. `other` indica código de um `listen` que o myhttp não lê.
pub(crate) struct PostmanScripts {
    pub(crate) before: String,
    pub(crate) after: String,
    pub(crate) other: bool,
}

/// Junta o código de cada `event` ativo, por `listen`. Evento desativado ou sem código não conta.
pub(crate) fn postman_scripts(event: Option<&Value>) -> PostmanScripts {
    let mut scripts = PostmanScripts {
        before: String::new(),
        after: String::new(),
        other: false,
    };
    let entries = event.and_then(Value::as_array).into_iter().flatten();
    for entry in entries.filter_map(Value::as_object) {
        if is_truthy(entry.get("disabled"), false) {
            continue;
        }
        let code = match entry.get("script").and_then(Value::as_object) {
            Some(script) => match script.get("exec") {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Array(lines)) => lines
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            },
            None => String::new(),
        };
        if code.trim().is_empty() {
            continue;
        }
        let target = match non_empty_str(entry.get("listen")) {
            Some("prerequest") => &mut scripts.before,
            Some("test") => &mut scripts.after,
            _ => {
                scripts.other = true;
                continue;
            }
        };
        if !target.is_empty() {
            target.push('\n');
        }
        target.push_str(&code);
    }
    scripts
}

/// Comenta cada linha de um script importado, para que não seja executado. Vazio continua vazio.
/// Além de `\n`, separam linhas `\r`, U+2028 e U+2029, que o JavaScript também reconhece.
pub(crate) fn commented_script(text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    text.replace("\r\n", "\n")
        .split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .map(|line| {
            if line.is_empty() {
                "//".to_owned()
            } else {
                format!("// {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Acrescenta o `Content-Type`, a menos que a requisição já defina um.
pub(crate) fn add_content_type(headers: &mut String, content_type: &str) {
    let defined = read_pair_lines(headers, ':')
        .any(|line| line.enabled && line.name.eq_ignore_ascii_case("content-type"));
    if defined {
        return;
    }
    if !headers.is_empty() {
        headers.push('\n');
    }
    headers.push_str("Content-Type: ");
    headers.push_str(content_type);
}

pub(crate) fn join_path(parent: &str, segment: &str) -> String {
    if parent.is_empty() {
        segment.to_owned()
    } else {
        format!("{parent}{FOLDER_SEP}{segment}")
    }
}

/// O Postman pode usar a própria URL como nome, e o relatório vai para o terminal.
pub(crate) fn safe_label(name: &str) -> String {
    let mut text: String = name.chars().filter(|c| !c.is_control()).collect();
    if let Some(scheme_end) = text.find("://") {
        // A consulta sai primeiro: um `@` nela não pode ser tomado pelo do usuário.
        if let Some(end) = text.find(['?', '#']) {
            text.truncate(end);
        }
        if let Some(at) = text.rfind('@')
            && at > scheme_end
        {
            text.replace_range(scheme_end + 3..=at, "");
        }
    } else if let Some(end) = text.find(['?', '#'])
        && text[end..].contains('=')
    {
        text.truncate(end);
    }
    text
}

fn extract_url_and_params(
    value: Option<&Value>,
    issues: &mut Vec<ImportIssue>,
) -> (String, String) {
    match value {
        Some(Value::String(raw)) => (raw.clone(), String::new()),
        Some(Value::Object(url_map)) => {
            let mut raw_url = non_empty_str(url_map.get("raw"))
                .map(str::to_string)
                .unwrap_or_else(|| build_structured_url(url_map));
            let mut params = if let Some(query) = url_map.get("query") {
                let parsed = pair_lines(Some(query), "key", '=', FieldKind::Params, issues);
                let (address, fragment) = match raw_url.split_once('#') {
                    Some((address, fragment)) => (address, Some(fragment)),
                    None => (raw_url.as_str(), None),
                };
                let base = address.split_once('?').map_or(address, |(base, _)| base);
                raw_url = match fragment {
                    Some(fragment) => format!("{base}#{fragment}"),
                    None => base.to_string(),
                };
                parsed
            } else {
                String::new()
            };

            if let Some(variables) = url_map.get("variable").and_then(Value::as_array) {
                for (key, value) in
                    variables_from_slice(variables, FieldKind::PathVariables, issues)
                {
                    raw_url = replace_path_variable(&raw_url, &key, &value);
                }
            }
            // O Postman envia `%` e `+` como estão; em `params` o núcleo os codificaria de novo.
            // As linhas desativadas não vão para a URL, onde passariam a ser enviadas.
            let (disabled, enabled): (Vec<_>, Vec<_>) =
                params.split('\n').partition(|line| is_disabled_line(line));
            if enabled.iter().any(|line| line.contains(['%', '+'])) {
                let query: Vec<_> = enabled.into_iter().map(escape_query_pair).collect();
                let end = raw_url.find('#').unwrap_or(raw_url.len());
                raw_url.insert_str(end, &format!("?{}", query.join("&")));
                params = disabled.join("\n");
            }
            (raw_url, params)
        }
        _ => (String::new(), String::new()),
    }
}

/// Escapa só o que quebraria a consulta dentro da URL, sem tocar nas `{{variáveis}}`.
fn escape_query_pair(pair: &str) -> String {
    let mut escaped = String::with_capacity(pair.len());
    for piece in pair.split_inclusive("}}") {
        let variable = match piece.rfind("{{") {
            Some(start) if piece.ends_with("}}") => start,
            _ => piece.len(),
        };
        for ch in piece[..variable].chars() {
            if matches!(ch, ' ' | '\\' | '#' | '&') || ch.is_ascii_control() {
                escaped.push_str(&format!("%{:02X}", u32::from(ch)));
            } else {
                escaped.push(ch);
            }
        }
        escaped.push_str(&piece[variable..]);
    }
    escaped
}

fn build_structured_url(url_map: &Map<String, Value>) -> String {
    let host = match url_map.get("host") {
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("."),
        Some(Value::String(host)) => host.clone(),
        _ => String::new(),
    };
    let path = match url_map.get("path") {
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("/"),
        Some(Value::String(path)) => path.clone(),
        _ => String::new(),
    };
    let port = match url_map.get("port") {
        Some(Value::String(port)) if !port.is_empty() => format!(":{port}"),
        Some(Value::Number(port)) => format!(":{port}"),
        _ => String::new(),
    };
    let scheme = match non_empty_str(url_map.get("protocol")) {
        Some(protocol) => format!("{protocol}://"),
        None => String::new(),
    };
    if path.is_empty() {
        format!("{scheme}{host}{port}")
    } else {
        format!("{scheme}{host}{port}/{path}")
    }
}

pub(crate) fn replace_path_variable(url: &str, key: &str, value: &str) -> String {
    if key.is_empty() {
        return url.to_string();
    }
    let pattern = format!("/:{key}");
    let mut result = String::with_capacity(url.len());
    let mut cursor = 0;
    while let Some(offset) = url[cursor..].find(&pattern) {
        let start = cursor + offset;
        let after = start + pattern.len();
        let boundary = url
            .as_bytes()
            .get(after)
            .is_none_or(|byte| matches!(byte, b'/' | b'?' | b'#'));
        if boundary {
            result.push_str(&url[cursor..start]);
            result.push('/');
            result.push_str(value);
            cursor = after;
        } else {
            let advance = start + 2;
            result.push_str(&url[cursor..advance]);
            cursor = advance;
        }
    }
    result.push_str(&url[cursor..]);
    result
}

/// Devolve o tipo e o conteúdo do corpo, mais o `Content-Type` que o Postman acrescentaria
/// e que o núcleo não deduz do tipo.
fn extract_body(
    value: Option<&Value>,
    issues: &mut Vec<ImportIssue>,
) -> (BodyType, String, Option<&'static str>) {
    let empty = (BodyType::None, String::new(), None);
    let Some(body) = value.and_then(Value::as_object) else {
        return empty;
    };
    if is_truthy(body.get("disabled"), false) {
        issues.push(ImportIssue::DisabledBody);
        return empty;
    }
    let Some(mode) = non_empty_str(body.get("mode")) else {
        return empty;
    };

    let unsupported = match mode {
        "raw" => {
            let language = body
                .get("options")
                .and_then(Value::as_object)
                .and_then(|options| options.get("raw"))
                .and_then(Value::as_object)
                .and_then(|raw| raw.get("language"))
                .and_then(Value::as_str);
            let (kind, content_type) = match language {
                Some("json") => (BodyType::Json, None),
                Some("xml") => (BodyType::Text, Some("application/xml")),
                Some("html") => (BodyType::Text, Some("text/html")),
                Some("javascript") => (BodyType::Text, Some("application/javascript")),
                _ => (BodyType::Text, None),
            };
            let raw = body
                .get("raw")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            return (kind, raw, content_type);
        }
        "urlencoded" => {
            let fields = pair_lines(
                body.get("urlencoded"),
                "key",
                '=',
                FieldKind::FormFields,
                issues,
            );
            return (BodyType::Form, fields, None);
        }
        "formdata" => {
            let has_file = body
                .get("formdata")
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
        "file" => "binário",
        "graphql" => "GraphQL",
        _ => UNKNOWN,
    };
    issues.push(ImportIssue::UnsupportedBody(unsupported));
    empty
}

/// Sem `auth` a regra é herdada; um tipo sem suporte não pode herdar outra credencial.
fn read_auth(auth: Option<&Value>, issues: &mut Vec<ImportIssue>) -> Auth {
    let none = |kind| (kind, String::new(), String::new());
    let auth = match auth {
        None | Some(Value::Null) => return none(AuthType::Inherit),
        Some(Value::Object(map)) if map.is_empty() => return none(AuthType::Inherit),
        Some(other) => other.as_object(),
    };
    let kind = auth
        .and_then(|auth| non_empty_str(auth.get("type")))
        .unwrap_or("");
    let mut values = read_auth_attributes(auth.and_then(|auth| auth.get(kind)));
    let mut take = |key: &str| values.remove(key).unwrap_or_default();

    match kind {
        "bearer" => (AuthType::Bearer, String::new(), take("token")),
        "basic" => (AuthType::Basic, take("username"), take("password")),
        "apikey" => {
            let mode = if take("in") == "query" {
                AuthType::ApiQuery
            } else {
                AuthType::ApiHeader
            };
            (mode, take("key"), take("value"))
        }
        "noauth" => none(AuthType::None),
        other => {
            let known = [
                "akamai", "asap", "awsv4", "digest", "edgegrid", "hawk", "jwt", "ntlm", "oauth1",
                "oauth2",
            ]
            .into_iter()
            .find(|name| *name == other);
            issues.push(ImportIssue::UnsupportedAuth(known.unwrap_or(UNKNOWN)));
            none(AuthType::None)
        }
    }
}

fn read_auth_attributes(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    match value {
        Some(Value::Object(map)) => {
            for (key, item_value) in map {
                values.insert(key.clone(), value_text(Some(item_value)));
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                let Some(entry) = item.as_object() else {
                    continue;
                };
                if let Some(key) = entry.get("key").and_then(Value::as_str) {
                    values.insert(key.to_string(), value_text(entry.get("value")));
                }
            }
        }
        _ => {}
    }
    values
}

/// Na forma textual, o Postman marca um cabeçalho desativado com `//`.
fn string_headers(raw: &str, issues: &mut Vec<ImportIssue>) -> String {
    let mut lines = Vec::new();
    let mut incompatible = 0;
    for line in raw.lines() {
        let converted = match line.trim_start().strip_prefix("//") {
            Some(disabled) => {
                let (name, value) = disabled.split_once(':').unwrap_or(("", disabled));
                write_pair_line(name, value.trim_start(), ':', false).ok()
            }
            // Um cabeçalho ativo começado por `# ` seria desativado em silêncio.
            None => (!is_disabled_line(line)).then(|| line.to_owned()),
        };
        match converted {
            Some(line) => lines.push(line),
            None => incompatible += 1,
        }
    }
    if incompatible > 0 {
        issues.push(ImportIssue::IncompatibleFields(
            FieldKind::Headers,
            incompatible,
        ));
    }
    lines.join("\n")
}

/// `name_key` é o campo que guarda o nome de cada linha no formato de origem.
pub(crate) fn pair_lines(
    items: Option<&Value>,
    name_key: &str,
    separator: char,
    field: FieldKind,
    issues: &mut Vec<ImportIssue>,
) -> String {
    let Some(items) = items.and_then(Value::as_array) else {
        return String::new();
    };
    let mut lines = Vec::new();
    let mut incompatible = 0;
    for item in items {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(key) = non_empty_str(entry.get(name_key)) else {
            continue;
        };
        let text = value_text(entry.get("value"));
        match write_pair_line(key, &text, separator, !is_disabled(entry)) {
            Ok(line) => lines.push(line),
            Err(_) => incompatible += 1,
        }
    }
    if incompatible > 0 {
        issues.push(ImportIssue::IncompatibleFields(field, incompatible));
    }
    lines.join("\n")
}

fn read_variables(items: Option<&Value>, issues: &mut Vec<ImportIssue>) -> Variables {
    items
        .and_then(Value::as_array)
        .map(|items| variables_from_slice(items, FieldKind::Variables, issues))
        .unwrap_or_default()
}

fn variables_from_slice(
    items: &[Value],
    field: FieldKind,
    issues: &mut Vec<ImportIssue>,
) -> Variables {
    let mut variables = Variables::new();
    let mut disabled = 0;
    for item in items {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(key) = non_empty_str(entry.get("key")) else {
            continue;
        };
        if is_disabled(entry) {
            disabled += 1;
            continue;
        }
        variables.insert(key.to_string(), value_text(entry.get("value")));
    }
    if disabled > 0 {
        issues.push(ImportIssue::Disabled(field, disabled));
    }
    variables
}

pub(crate) fn is_disabled(entry: &Map<String, Value>) -> bool {
    is_truthy(entry.get("disabled"), false) || !is_truthy(entry.get("enabled"), true)
}

pub(crate) fn value_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

pub(crate) fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

pub(crate) fn is_truthy(value: Option<&Value>, default: bool) -> bool {
    match value {
        None => default,
        Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}
