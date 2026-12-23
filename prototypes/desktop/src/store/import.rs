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
    /// O que parece já existir, na ordem do arquivo.
    pub duplicates: Vec<Duplicate>,
}

/// Requisição ou ambiente importado que parece já existir. Só entra se for marcado.
#[derive(Debug, PartialEq, Eq)]
pub struct Duplicate {
    /// ID na importação.
    id: String,
    pub label: String,
    slot: Slot,
    pub selected: bool,
}

/// Onde a duplicata aparece no resumo.
#[derive(Debug, PartialEq, Eq)]
enum Slot {
    Collection(usize),
    Environment(usize),
}

impl Summary {
    /// O arquivo não tem o que acrescentar, seja qual for a escolha.
    pub fn is_empty(&self) -> bool {
        self.collections.is_empty() && self.environments.is_empty()
    }

    pub fn select_all(&mut self, selected: bool) {
        for duplicate in &mut self.duplicates {
            duplicate.selected = selected;
        }
    }

    /// IDs importados que ficam de fora. Itens novos nunca estão aqui.
    pub fn skipped(&self) -> BTreeSet<String> {
        self.unselected()
            .map(|duplicate| duplicate.id.clone())
            .collect()
    }

    /// Coleções que entram com a escolha atual, com o número de requisições.
    pub fn entering_collections(&self) -> Vec<(&str, usize)> {
        let mut counts: Vec<usize> = self.collections.iter().map(|(_, count)| *count).collect();
        for duplicate in self.unselected() {
            if let Slot::Collection(at) = duplicate.slot {
                counts[at] -= 1;
            }
        }
        self.collections
            .iter()
            .zip(counts)
            .filter(|(_, count)| *count > 0)
            .map(|((name, _), count)| (name.as_str(), count))
            .collect()
    }

    /// Ambientes que entram com a escolha atual.
    pub fn entering_environments(&self) -> Vec<&str> {
        let skipped: BTreeSet<usize> = self
            .unselected()
            .filter_map(|duplicate| match duplicate.slot {
                Slot::Environment(at) => Some(at),
                Slot::Collection(_) => None,
            })
            .collect();
        self.environments
            .iter()
            .enumerate()
            .filter(|(at, _)| !skipped.contains(at))
            .map(|(_, name)| name.as_str())
            .collect()
    }

    fn unselected(&self) -> impl Iterator<Item = &Duplicate> {
        self.duplicates
            .iter()
            .filter(|duplicate| !duplicate.selected)
    }
}

impl Import {
    /// Coleções e ambientes de uma pasta exportada, como itens de importação.
    fn from_workspace(workspace: Workspace) -> Self {
        let mut warnings = Vec::new();
        if !workspace.extra.is_empty() {
            // Os perfis OAuth e outras configurações do arquivo não são cópias, então ficam de fora.
            let keys: Vec<&str> = workspace.extra.keys().map(String::as_str).collect();
            warnings.push(format!(
                "Configurações do arquivo não entram na importação: {}.",
                keys.join(", ")
            ));
        }
        let items = workspace
            .collections
            .into_iter()
            .map(ImportedItem::Collection)
            .chain(
                workspace
                    .environments
                    .into_iter()
                    .map(ImportedItem::Environment),
            )
            .collect();
        Self { items, warnings }
    }
}

/// Lê uma pasta exportada pelo Git. Pode demorar: não chame na thread da interface.
pub fn read_import_folder(path: &Path) -> Result<Import, String> {
    let source = super::export::import_source(path);
    let workspace = Workspace::import_files(&source).map_err(|error| error.to_string())?;
    Ok(Import::from_workspace(workspace))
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

/// Acrescenta o item, menos os IDs em `skipped`, pela regra de reimportação do núcleo: nada é
/// substituído e uma coleção sem requisições não entra. Devolve o ID criado.
fn add(
    workspace: &mut Workspace,
    item: &ImportedItem,
    skipped: &BTreeSet<String>,
) -> Result<Option<String>, String> {
    let mut ids: BTreeSet<String> = match item {
        ImportedItem::Collection(collection) => collection
            .requests
            .iter()
            .map(|request| request.id.clone())
            .collect(),
        ImportedItem::Environment(environment) => BTreeSet::from([environment.id.clone()]),
    };
    ids.retain(|id| !skipped.contains(id));
    workspace
        .apply_import(item, &ids)
        .map_err(|error| error.to_string())
}

impl Store {
    /// O que a importação acrescentaria, sem alterar nada.
    pub fn preview_import(&self, import: &Import) -> Result<Summary, String> {
        let mut added = Workspace::default();
        let mut warnings = Vec::new();
        let mut duplicates = Vec::new();
        let (mut folders, mut requests, mut environments) = (0, 0, 0);
        for item in &import.items {
            // Um item importado pode coincidir com vários; aparece uma vez.
            let repeated: BTreeSet<String> = self
                .workspace
                .find_duplicates(item)
                .into_iter()
                .map(|duplicate| duplicate.imported_id)
                .collect();
            let created = add(&mut added, item, &BTreeSet::new())?;
            match item {
                ImportedItem::Collection(collection) => {
                    requests += repeated.len();
                    let copy = created.and(added.collections.last());
                    match copy {
                        Some(copy) => folders += collection.folders.len() - copy.folders.len(),
                        None => warnings.push(format!(
                            "A coleção \"{}\" não tem requisições e não entra.",
                            collection.name
                        )),
                    }
                    let found = collection
                        .requests
                        .iter()
                        .filter(|request| repeated.contains(&request.id));
                    duplicates.extend(found.map(|request| {
                        let folder = if request.folder.is_empty() {
                            String::new()
                        } else {
                            format!(", pasta \"{}\"", request.folder)
                        };
                        Duplicate {
                            id: request.id.clone(),
                            label: format!(
                                "{} ({} em \"{}\"{folder})",
                                request.name, request.method, collection.name
                            ),
                            // Com duplicatas há requisições, então a coleção acabou de entrar.
                            slot: Slot::Collection(added.collections.len() - 1),
                            selected: false,
                        }
                    }));
                }
                ImportedItem::Environment(environment) => {
                    environments += repeated.len();
                    if repeated.contains(&environment.id) {
                        duplicates.push(Duplicate {
                            id: environment.id.clone(),
                            label: format!("Ambiente \"{}\"", environment.name),
                            slot: Slot::Environment(added.environments.len() - 1),
                            selected: false,
                        });
                    }
                }
            }
        }
        if folders > 0 {
            warnings.push(format!("Pastas sem requisições não entram: {folders}."));
        }
        if requests > 0 {
            warnings.push(format!(
                "Requisições que parecem já existir (mesmo método, URL, pasta e nome): {requests}. \
                 Só entram as marcadas, como cópias; nada é substituído."
            ));
        }
        if environments > 0 {
            warnings.push(format!(
                "Ambientes com o nome de um que já existe: {environments}. \
                 Só entram os marcados, como cópias; nada é substituído."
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
            duplicates,
        })
    }

    /// Acrescenta ao fim do workspace, numa única gravação, tudo menos os IDs em `skipped`, sem
    /// mudar o ambiente ativo. Devolve o ID da primeira coleção criada.
    pub fn import(
        &mut self,
        import: &Import,
        skipped: &BTreeSet<String>,
    ) -> Result<Option<String>, String> {
        let mut next = self.workspace.clone();
        let mut first = None;
        for item in &import.items {
            let created = add(&mut next, item, skipped)?;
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
