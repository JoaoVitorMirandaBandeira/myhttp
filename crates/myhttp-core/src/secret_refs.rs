//! Referências ao cofre vindas de arquivos de terceiros.
//!
//! No envio, a referência é trocada pelo valor local, mas o destino é escolhido por quem
//! escreveu o arquivo. Por isso todo importador passa o resultado por aqui. A limpeza é feita
//! depois da conversão, que junta partes de URL e decodifica formulários.
//!
//! Nomes de itens e de pastas não são resolvidos no envio e ficam como vieram: o caminho
//! identifica a pasta, e alterá-lo poderia trocar credenciais entre pastas.

use std::sync::LazyLock;

use regex::Regex;

use crate::import::{
    FOLDER_SEP, FieldKind, ImportIssue, ImportNote, ImportedItem, NoteScope, join_path, safe_label,
};
use crate::pairs::read_pair_lines;
use crate::workspace::{
    BodyType, Collection, Environment, Request, Upload, UploadField, Variables,
};

/// Prefixo padrão das referências persistidas em vez de segredos em texto claro.
pub const SECRET_REF_PREFIX: &str = "myhttp-secret://";

/// O prefixo, a origem e o identificador, que não tem `/`: o que vem depois fica. Os começos
/// de referência colados antes saem junto, para que não se juntem à sobra numa referência nova.
///
/// O espaço opcional cobre o cabeçalho cujo nome é a referência: o `:` dela separa nome e
/// valor, e a linha é remontada como `myhttp-secret: //...`.
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    let (scheme, rest) = SECRET_REF_PREFIX
        .split_once(':')
        .expect("o prefixo tem `:`");
    let start = format!("{}: ?", regex::escape(scheme));
    Regex::new(&format!(
        "(?:{start}/{{0,2}})*{start}{}[A-Za-z0-9._:-]*(?:/[A-Za-z0-9._:-]*)?",
        regex::escape(rest)
    ))
    .expect("expressão de referência válida")
});

/// Para os relatórios, que não podem repetir o nome da referência.
pub(crate) fn hide_references(text: &str) -> String {
    REFERENCE
        .replace_all(text, "[referência removida]")
        .into_owned()
}

/// Remove as referências do texto e devolve quantas havia.
pub(crate) fn strip_references(text: &mut String) -> usize {
    let count = REFERENCE.find_iter(text).count();
    if count > 0 {
        *text = REFERENCE.replace_all(text, "").into_owned();
    }
    count
}

/// Em linhas de pares o nome também é resolvido no envio. A linha que fica sem nome sai,
/// porque impediria o envio.
fn strip_pairs(text: &mut String, separator: char) -> usize {
    if !REFERENCE.is_match(text) {
        return 0;
    }
    let mut count = 0;
    let lines: Vec<String> = text
        .split('\n')
        .filter_map(|line| {
            let mut line = line.to_owned();
            let found = strip_references(&mut line);
            count += found;
            let usable =
                found == 0 || read_pair_lines(&line, separator).any(|pair| !pair.name.is_empty());
            usable.then_some(line)
        })
        .collect();
    *text = lines.join("\n");
    count
}

fn strip_variables(variables: &mut Variables) -> usize {
    let mut count = 0;
    variables.retain(|name, value| {
        // Com a referência no nome, a variável sai inteira.
        if name.contains(SECRET_REF_PREFIX) {
            count += 1;
            return false;
        }
        count += strip_references(value);
        true
    });
    count
}

/// Referências removidas de um item, por campo. Campos sem nenhuma não entram.
#[derive(Default)]
pub(crate) struct Removed(Vec<(FieldKind, usize)>);

impl Removed {
    fn add(&mut self, field: FieldKind, count: usize) {
        if count > 0 {
            self.0.push((field, count));
        }
    }

    pub(crate) fn fields(&self) -> impl Iterator<Item = FieldKind> {
        self.0.iter().map(|(field, _)| *field)
    }

    fn report(self, scope: NoteScope, label: &str, notes: &mut Vec<ImportNote>) {
        notes.extend(self.0.into_iter().map(|(field, count)| ImportNote {
            scope,
            path: hide_references(label),
            issue: ImportIssue::SecretReference(field, count),
        }));
    }
}

pub(crate) fn strip_request(request: &mut Request) -> Removed {
    let mut removed = Removed::default();
    removed.add(
        FieldKind::Auth,
        strip_references(&mut request.auth_name) + strip_references(&mut request.auth_value),
    );
    removed.add(FieldKind::Url, strip_references(&mut request.url));
    removed.add(
        FieldKind::Scripts,
        strip_references(&mut request.script_before) + strip_references(&mut request.script_after),
    );
    removed.add(FieldKind::Headers, strip_pairs(&mut request.headers, ':'));
    // Um nome com referência não pode dizer qual herdado desativar: sai, e o herdado volta.
    let mut disabled = 0;
    request.disabled_inherited_headers.retain_mut(|name| {
        disabled += strip_references(name);
        !name.trim().is_empty()
    });
    removed.add(FieldKind::Headers, disabled);
    removed.add(FieldKind::Params, strip_pairs(&mut request.params, '='));
    if request.body_type == BodyType::Form {
        removed.add(FieldKind::FormFields, strip_pairs(&mut request.body, '='));
    } else {
        removed.add(FieldKind::Body, strip_references(&mut request.body));
    }
    // A consulta e as variáveis GraphQL seguem a regra do corpo comum.
    if let Some(graphql) = &mut request.graphql {
        removed.add(
            FieldKind::Body,
            strip_references(&mut graphql.query) + strip_references(&mut graphql.variables),
        );
    }
    if let Some(Upload::Multipart { fields }) = &mut request.upload {
        let mut count = 0;
        fields.retain_mut(|field| {
            let name = match field {
                UploadField::Text { name, value } => {
                    count += strip_references(value);
                    name
                }
                UploadField::File {
                    name,
                    path,
                    file_name,
                    content_type,
                } => {
                    // Tirar só a referência do caminho poderia selecionar outro arquivo.
                    if REFERENCE.is_match(path) {
                        count += 1;
                        return false;
                    }
                    for option in [file_name, content_type] {
                        if let Some(text) = option {
                            count += strip_references(text);
                            if text.is_empty() {
                                *option = None;
                            }
                        }
                    }
                    name
                }
            };
            count += strip_references(name);
            !name.trim().is_empty()
        });
        removed.add(FieldKind::FormFields, count);
        if fields.is_empty() {
            request.upload = None;
        }
    }
    removed.add(
        FieldKind::Variables,
        strip_variables(&mut request.variables),
    );
    removed
}

/// Caminho de pasta como o relatório o mostra.
fn shown_path(path: &str) -> String {
    path.split(FOLDER_SEP)
        .map(safe_label)
        .collect::<Vec<_>>()
        .join(FOLDER_SEP)
}

pub(crate) fn neutralize_collection(collection: &mut Collection, notes: &mut Vec<ImportNote>) {
    let mut removed = Removed::default();
    removed.add(
        FieldKind::Auth,
        strip_references(&mut collection.auth_name) + strip_references(&mut collection.auth_value),
    );
    removed.add(
        FieldKind::Variables,
        strip_variables(&mut collection.variables),
    );
    removed.add(
        FieldKind::Headers,
        strip_pairs(&mut collection.headers, ':'),
    );
    removed.report(NoteScope::Collection, &safe_label(&collection.name), notes);

    for folder in &mut collection.folders {
        let mut removed = Removed::default();
        removed.add(
            FieldKind::Auth,
            strip_references(&mut folder.auth_name) + strip_references(&mut folder.auth_value),
        );
        removed.add(FieldKind::Variables, strip_variables(&mut folder.variables));
        removed.add(FieldKind::Headers, strip_pairs(&mut folder.headers, ':'));
        removed.report(NoteScope::Folder, &shown_path(&folder.path), notes);
    }

    for request in &mut collection.requests {
        let label = join_path(&shown_path(&request.folder), &safe_label(&request.name));
        strip_request(request).report(NoteScope::Request, &label, notes);
    }
}

fn neutralize_environment(environment: &mut Environment, notes: &mut Vec<ImportNote>) {
    let mut removed = Removed::default();
    removed.add(
        FieldKind::Variables,
        strip_variables(&mut environment.variables),
    );
    removed.report(
        NoteScope::Environment,
        &safe_label(&environment.name),
        notes,
    );
}

/// Limpa os itens importados e acrescenta ao relatório onde havia referências.
pub(crate) fn neutralize_items(items: &mut [ImportedItem], notes: &mut Vec<ImportNote>) {
    // Os avisos anteriores citam nomes do arquivo, que podem conter uma referência.
    for note in notes.iter_mut() {
        note.path = hide_references(&note.path);
    }
    for item in items {
        match item {
            ImportedItem::Collection(collection) => neutralize_collection(collection, notes),
            ImportedItem::Environment(environment) => neutralize_environment(environment, notes),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphql_references_are_stripped_like_the_body() {
        let mut request: Request = serde_json::from_value(serde_json::json!({
            "id": "r",
            "name": "Consulta",
            "method": "POST",
            "url": "https://example.invalid/graphql",
            "headers": "",
            "params": "",
            "body_type": "Nenhum",
            "body": "",
            "auth_type": "Nenhuma",
            "auth_name": "",
            "auth_value": "",
            "folder": "",
            "graphql": {
                "query": "{ a(t: \"myhttp-secret://env/TOKEN\") }",
                "variables": "{\"k\": \"myhttp-secret://env/K\"}"
            }
        }))
        .unwrap();
        let removed = strip_request(&mut request);
        let graphql = request.graphql.unwrap();
        assert!(
            !graphql.query.contains(SECRET_REF_PREFIX),
            "{}",
            graphql.query
        );
        assert!(
            !graphql.variables.contains(SECRET_REF_PREFIX),
            "{}",
            graphql.variables
        );
        assert_eq!(removed.fields().count(), 1);
    }
}
