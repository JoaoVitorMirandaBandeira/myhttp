//! Importação de Postman, Insomnia e OpenAPI. Os importadores e a regra de reimportação são
//! do núcleo; aqui só se reconhece o formato, se resume o que entra e se grava.

use std::{collections::BTreeSet, fs::File, io::Read, path::Path};

use myhttp_core::{
    ImportedItem, InsomniaError, OpenApiError, OpenApiImport, OperationStatus, Workspace,
    import_insomnia, import_openapi, import_postman_value,
};
use serde_json::Value;

use super::Store;

/// Só protege a memória: o OpenAPI tem um limite menor, do núcleo.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

const UNKNOWN: &str = "Formato não reconhecido. Escolha uma coleção ou um ambiente do Postman, \
     uma exportação JSON v4 do Insomnia ou um documento OpenAPI 3.0 ou 3.1.";

/// Arquivo já interpretado, à espera da confirmação.
#[derive(Debug)]
pub struct Import {
    items: Vec<ImportedItem>,
    /// Avisos do importador.
    warnings: Vec<String>,
}

/// O que a confirmação mostra antes de gravar.
#[derive(Debug, PartialEq, Eq)]
pub struct Summary {
    /// Nome e número de requisições de cada coleção que entra.
    pub collections: Vec<(String, usize)>,
    /// Nome de cada ambiente que entra.
    pub environments: Vec<String>,
    /// O que fica de fora ou se repete, seguido dos avisos do importador.
    pub warnings: Vec<String>,
}

impl Summary {
    pub fn is_empty(&self) -> bool {
        self.collections.is_empty() && self.environments.is_empty()
    }
}

/// Lê e interpreta o arquivo. Pode demorar: não chame na thread da interface.
pub fn read_import(path: &Path) -> Result<Import, String> {
    let mut data = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut data))
        .map_err(|error| format!("Não foi possível ler o arquivo: {error}"))?;
    if data.len() as u64 > MAX_BYTES {
        return Err("O arquivo excede o limite de 64 MiB.".to_owned());
    }
    parse_import(&data)
}

/// Reconhece o formato pelo conteúdo, sem olhar o nome do arquivo.
pub(super) fn parse_import(data: &[u8]) -> Result<Import, String> {
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let Ok(document) = serde_json::from_slice::<Value>(data) else {
        return parse_text(data);
    };
    let has = |key: &str| document.get(key).is_some();
    let text = |key: &str| document.get(key).and_then(Value::as_str);
    if text("_type") == Some("export")
        || has("__export_format")
        || text("type").is_some_and(|kind| kind.contains("insomnia.rest/5"))
    {
        insomnia(data)
    } else if has("openapi") || has("swagger") {
        import_openapi(data)
            .map(openapi)
            .map_err(|error| error.to_string())
    } else if has("item") || has("values") || has("_postman_variable_scope") {
        let import = import_postman_value(&document).map_err(|error| error.to_string())?;
        Ok(Import {
            items: vec![import.item],
            warnings: import.notes.iter().map(ToString::to_string).collect(),
        })
    } else {
        Err(UNKNOWN.to_owned())
    }
}

/// O que não é JSON só pode ser OpenAPI em YAML, ou o YAML do Insomnia, que é recusado.
fn parse_text(data: &[u8]) -> Result<Import, String> {
    match import_openapi(data) {
        Ok(import) => Ok(openapi(import)),
        Err(OpenApiError::Invalid | OpenApiError::NotOpenApi) => match import_insomnia(data) {
            Err(error @ InsomniaError::Version5) => Err(error.to_string()),
            _ => Err(UNKNOWN.to_owned()),
        },
        Err(error) => Err(error.to_string()),
    }
}

fn insomnia(data: &[u8]) -> Result<Import, String> {
    let import = import_insomnia(data).map_err(|error| error.to_string())?;
    Ok(Import {
        items: import.items,
        warnings: import.notes.iter().map(ToString::to_string).collect(),
    })
}

fn openapi(import: OpenApiImport) -> Import {
    let mut warnings = Vec::new();
    for entry in &import.report {
        let operation = match &entry.method {
            Some(method) => format!("{method} {}", entry.path),
            None => entry.path.clone(),
        };
        match &entry.status {
            OperationStatus::Imported => {}
            OperationStatus::Incomplete(reasons) => {
                warnings.push(format!("Incompleta: {operation} - {}", reasons.join(" ")));
            }
            OperationStatus::Ignored(reason) => {
                warnings.push(format!("Ignorada: {operation} - {reason}"));
            }
        }
    }
    warnings.extend(import.notes);
    Import {
        items: vec![ImportedItem::Collection(import.collection)],
        warnings,
    }
}

/// Acrescenta o item inteiro pela regra de reimportação do núcleo: nada é substituído e uma
/// coleção sem requisições não entra. Devolve o ID criado.
fn add(workspace: &mut Workspace, item: &ImportedItem) -> Result<Option<String>, String> {
    let ids: BTreeSet<String> = match item {
        ImportedItem::Collection(collection) => collection
            .requests
            .iter()
            .map(|request| request.id.clone())
            .collect(),
        ImportedItem::Environment(environment) => BTreeSet::from([environment.id.clone()]),
    };
    workspace
        .apply_import(item, &ids)
        .map_err(|error| error.to_string())
}

impl Store {
    /// O que a importação acrescentaria, sem alterar nada.
    pub fn preview_import(&self, import: &Import) -> Result<Summary, String> {
        let mut added = Workspace::default();
        let mut warnings = Vec::new();
        let (mut folders, mut requests, mut environments) = (0, 0, 0);
        for item in &import.items {
            // Um item importado pode coincidir com vários; conta uma vez.
            let repeated = self
                .workspace
                .find_duplicates(item)
                .into_iter()
                .map(|duplicate| duplicate.imported_id)
                .collect::<BTreeSet<_>>()
                .len();
            let created = add(&mut added, item)?;
            match item {
                ImportedItem::Collection(collection) => {
                    requests += repeated;
                    let copy = created.and(added.collections.last());
                    match copy {
                        Some(copy) => folders += collection.folders.len() - copy.folders.len(),
                        None => warnings.push(format!(
                            "A coleção \"{}\" não tem requisições e não entra.",
                            collection.name
                        )),
                    }
                }
                ImportedItem::Environment(_) => environments += repeated,
            }
        }
        if folders > 0 {
            warnings.push(format!("Pastas sem requisições não entram: {folders}."));
        }
        if requests > 0 {
            warnings.push(format!(
                "Requisições que parecem já existir (mesmo método, URL, pasta e nome): {requests}. \
                 Entram como cópias; nada é substituído."
            ));
        }
        if environments > 0 {
            warnings.push(format!(
                "Ambientes com o nome de um que já existe: {environments}. \
                 Entram como cópias; nada é substituído."
            ));
        }
        warnings.extend(import.warnings.iter().cloned());
        Ok(Summary {
            collections: added
                .collections
                .into_iter()
                .map(|collection| (collection.name, collection.requests.len()))
                .collect(),
            environments: added
                .environments
                .into_iter()
                .map(|environment| environment.name)
                .collect(),
            warnings,
        })
    }

    /// Acrescenta tudo ao fim do workspace numa única gravação, sem mudar o ambiente ativo.
    /// Devolve o ID da primeira coleção criada.
    pub fn import(&mut self, import: &Import) -> Result<Option<String>, String> {
        let mut next = self.workspace.clone();
        let mut first = None;
        for item in &import.items {
            let created = add(&mut next, item)?;
            if matches!(item, ImportedItem::Collection(_)) {
                first = first.or(created);
            }
        }
        if next != self.workspace {
            self.write(next)?;
        }
        Ok(first)
    }
}
