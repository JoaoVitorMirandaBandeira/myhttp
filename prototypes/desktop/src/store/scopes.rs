//! Variáveis e autenticação de coleção e pasta, e os campos de autenticação que a
//! requisição usa do mesmo jeito. Herança e precedência são do núcleo.

use std::collections::BTreeMap;

use myhttp_core::{AuthType, Collection, Folder, Request, Workspace};

use super::{
    Active, Form, NodeRef, Row, Store, fresh_id, lines_to_rows, structure, variable_name_error,
    write_rows,
};

/// O mesmo mapa que o núcleo guarda em cada escopo.
pub type Variables = BTreeMap<String, String>;

/// Todos os tipos do núcleo, na ordem do seletor.
pub const AUTH_KINDS: [AuthType; 6] = [
    AuthType::Inherit,
    AuthType::None,
    AuthType::Bearer,
    AuthType::Basic,
    AuthType::ApiHeader,
    AuthType::ApiQuery,
];

/// Token sugerido ao escolher Bearer.
const TOKEN_HINT: &str = "{{token}}";

pub fn auth_label(kind: AuthType) -> &'static str {
    match kind {
        AuthType::Inherit => "Herdar",
        AuthType::None => "Sem autenticação",
        AuthType::Bearer => "Bearer token",
        AuthType::Basic => "Basic",
        AuthType::ApiHeader => "API key no header",
        AuthType::ApiQuery => "API key na URL",
    }
}

/// Basic e as API keys têm um nome além do valor.
pub fn uses_name(kind: AuthType) -> bool {
    matches!(
        kind,
        AuthType::Basic | AuthType::ApiHeader | AuthType::ApiQuery
    )
}

/// Campos de autenticação na tela. O token fica separado da senha e da chave, para
/// trocar de tipo não transformar um no outro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthFields {
    pub token: String,
    pub name: String,
    pub value: String,
}

pub fn read_auth(kind: AuthType, name: &str, value: &str) -> AuthFields {
    let mut fields = AuthFields {
        token: TOKEN_HINT.to_owned(),
        name: String::new(),
        value: String::new(),
    };
    if kind == AuthType::Bearer {
        fields.token = value.to_owned();
    } else if uses_name(kind) {
        fields.name = name.to_owned();
        fields.value = value.to_owned();
    }
    fields
}

/// Os campos que o tipo usa mudaram?
pub fn auth_differs(kind: AuthType, new: &AuthFields, old: &AuthFields) -> bool {
    (kind == AuthType::Bearer && new.token != old.token)
        || (uses_name(kind) && (new.name != old.name || new.value != old.value))
}

/// Grava só o que o tipo usa; Herdar e Sem autenticação não tocam nos textos.
pub fn write_auth(kind: AuthType, fields: &AuthFields, name: &mut String, value: &mut String) {
    if kind == AuthType::Bearer {
        value.clone_from(&fields.token);
    } else if uses_name(kind) {
        name.clone_from(&fields.name);
        value.clone_from(&fields.value);
    }
}

/// Um rascunho que trocou o tipo mantém à mão o que o arquivo tinha, nos campos que o
/// tipo atual não usa, para voltar a ele sem digitar de novo.
pub fn recall_auth(form: &mut Form, saved: &Request) {
    let fields = read_auth(saved.auth_type, &saved.auth_name, &saved.auth_value);
    if saved.auth_type == AuthType::Bearer && form.auth != AuthType::Bearer {
        form.token = fields.token;
    } else if uses_name(saved.auth_type) && !uses_name(form.auth) {
        form.auth_name = fields.name;
        form.auth_value = fields.value;
    }
}

/// O que a aba de uma coleção ou pasta mostra.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeForm {
    pub variables: Vec<(String, String)>,
    pub auth: AuthType,
    pub auth_fields: AuthFields,
    /// Cabeçalhos herdados pelas requisições, como a tabela da requisição os mostra.
    pub headers: Vec<Row>,
}

impl ScopeForm {
    /// Só o que é gravado: sem linhas em branco, sem espaços das pontas e sem campos que o tipo
    /// não usa. Descrição, origem da linha e a marca de digitada não entram: o arquivo não as guarda.
    pub fn normalized(&self) -> Self {
        let mut form = self.clone();
        let mut name = String::new();
        let mut value = String::new();
        write_auth(self.auth, &self.auth_fields, &mut name, &mut value);
        form.auth_fields = read_auth(self.auth, &name, &value);
        form.variables
            .retain(|(name, value)| !name.is_empty() || !value.is_empty());
        form.variables.sort();
        form.headers = self
            .headers
            .iter()
            .filter(|row| !(row.key.trim().is_empty() && row.value.trim().is_empty()))
            .map(|row| Row {
                key: row.key.trim().to_owned(),
                value: row.value.trim().to_owned(),
                enabled: row.enabled,
                ..Row::default()
            })
            .collect();
        form
    }
}

/// Uma aba de coleção ou pasta está não salva se o que mostra não é o que o arquivo tem. Uma
/// edição em lote inválida (`Err`) nunca é igual ao arquivo.
pub fn scope_unsaved(saved: &ScopeForm, shown: &Result<ScopeForm, String>) -> bool {
    match shown {
        Ok(shown) => saved.normalized() != shown.normalized(),
        Err(_) => true,
    }
}

/// Monta o mapa de variáveis, recusando o que ele não representa.
pub fn collect_variables<'a>(
    rows: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<Variables, String> {
    let mut variables = BTreeMap::new();
    for (name, value) in rows {
        if name.is_empty() {
            if value.is_empty() {
                continue;
            }
            return Err("Há uma variável com valor e sem nome.".to_owned());
        }
        if let Some(error) = variable_name_error(name) {
            return Err(error);
        }
        if variables
            .insert(name.to_owned(), value.to_owned())
            .is_some()
        {
            return Err(format!("A variável \"{name}\" está repetida."));
        }
    }
    Ok(variables)
}

/// O que a aba de um escopo mostra, de um escopo com estes valores no arquivo.
struct Stored<'a> {
    variables: &'a Variables,
    kind: AuthType,
    name: &'a str,
    value: &'a str,
    headers: &'a str,
}

fn form_of(stored: Stored<'_>) -> ScopeForm {
    ScopeForm {
        variables: stored
            .variables
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
        auth: stored.kind,
        auth_fields: read_auth(stored.kind, stored.name, stored.value),
        headers: lines_to_rows(stored.headers, ':'),
    }
}

/// Sem caminho, a própria coleção. Pasta que só existe nas requisições não define nada.
pub fn scope_form(collection: &Collection, path: Option<&str>) -> ScopeForm {
    let Some(path) = path else {
        return form_of(Stored {
            variables: &collection.variables,
            kind: collection.auth_type,
            name: &collection.auth_name,
            value: &collection.auth_value,
            headers: &collection.headers,
        });
    };
    match collection.folders.iter().find(|folder| folder.path == path) {
        Some(folder) => form_of(Stored {
            variables: &folder.variables,
            kind: folder.auth_type,
            name: &folder.auth_name,
            value: &folder.auth_value,
            headers: &folder.headers,
        }),
        None => form_of(Stored {
            variables: &Variables::new(),
            kind: AuthType::Inherit,
            name: "",
            value: "",
            headers: "",
        }),
    }
}

/// Aplica o formulário sobre a coleção, ou sobre a pasta do caminho.
pub fn apply_scope(
    collection: &mut Collection,
    path: Option<&str>,
    form: &ScopeForm,
) -> Result<(), String> {
    if form.normalized() == scope_form(collection, path).normalized() {
        return Ok(());
    }
    let variables = collect_variables(
        form.variables
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str())),
    )?;
    let headers = write_rows(&form.headers, "cabeçalhos", ':')?;
    let (target, kind, name, value, stored_headers) = match path {
        None => (
            &mut collection.variables,
            &mut collection.auth_type,
            &mut collection.auth_name,
            &mut collection.auth_value,
            &mut collection.headers,
        ),
        Some(path) => {
            let index = match collection
                .folders
                .iter()
                .position(|folder| folder.path == path)
            {
                Some(index) => index,
                None => {
                    collection.folders.push(Folder {
                        id: fresh_id(),
                        path: path.to_owned(),
                        variables: Variables::new(),
                        auth_type: AuthType::Inherit,
                        auth_name: String::new(),
                        auth_value: String::new(),
                        headers: String::new(),
                        extra: BTreeMap::new(),
                    });
                    collection.folders.len() - 1
                }
            };
            let folder = &mut collection.folders[index];
            (
                &mut folder.variables,
                &mut folder.auth_type,
                &mut folder.auth_name,
                &mut folder.auth_value,
                &mut folder.headers,
            )
        }
    };
    *target = variables;
    *kind = form.auth;
    write_auth(form.auth, &form.auth_fields, name, value);
    *stored_headers = headers;
    Ok(())
}

/// Coleção e caminho do item; uma requisição não é um escopo editado em aba própria.
pub fn scope_target(node: &NodeRef) -> Option<(&str, Option<&str>)> {
    match node {
        NodeRef::Collection(id) => Some((id, None)),
        NodeRef::Folder { collection, path } => Some((collection, Some(path))),
        NodeRef::Request(_) => None,
    }
}

fn position(workspace: &Workspace, id: &str) -> Result<usize, String> {
    structure::collection_index(workspace, id)
}

impl Store {
    /// O escopo como está no arquivo; ausente se ele não existe mais.
    pub fn scope_form(&self, node: &NodeRef) -> Option<ScopeForm> {
        self.node_name(node)?;
        let (id, path) = scope_target(node)?;
        let index = position(self.workspace(), id).ok()?;
        Some(scope_form(&self.workspace().collections[index], path))
    }

    pub fn save_scope(
        &mut self,
        node: &NodeRef,
        form: &ScopeForm,
        active: Active,
    ) -> Result<(), String> {
        let saved = self
            .scope_form(node)
            .ok_or("A pasta ou coleção não existe mais.")?;
        let (id, path) = scope_target(node).ok_or("Item sem variáveis próprias.")?;
        let mut next = self.workspace.clone();
        if form.normalized() != saved.normalized() {
            let index = position(&next, id)?;
            if let Some(path) = path {
                structure::check_path(path)?;
                // Declarar só esta pasta a passaria à frente das irmãs na árvore.
                if !next.collections[index]
                    .folders
                    .iter()
                    .any(|folder| folder.path == path)
                {
                    structure::declare_folders(&mut next, id)?;
                }
            }
            apply_scope(&mut next.collections[index], path, form)?;
        }
        if let Active::Id(environment) = active {
            next.active_environment = environment;
        }
        if next != self.workspace {
            self.write(next)?;
        }
        Ok(())
    }
}
