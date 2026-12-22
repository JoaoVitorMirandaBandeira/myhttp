//! Coleções versionáveis: o workspace como uma árvore de arquivos JSON estável.
//! O layout está descrito em `docs/colecoes-em-arquivos.md`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tempfile::TempDir;
use thiserror::Error;

use crate::workspace::{Collection, Environment, Folder, Request, Workspace};

const MANIFEST: &str = "myhttp.json";
const FORMAT: &str = "myhttp-files";
const LAYOUT: u64 = 1;
const COLLECTIONS: &str = "colecoes";
const ENVIRONMENTS: &str = "ambientes";
const COLLECTION_FILE: &str = "colecao.json";
const FOLDER_FILE: &str = "pasta.json";
const FOLDER_SEP: &str = " / ";
const STAGING_PREFIX: &str = ".myhttp-export-";
const MAX_NAME_BYTES: usize = 80;

#[derive(Debug, Error)]
pub enum FilesError {
    #[error("{path}: {problem}")]
    Invalid { path: String, problem: String },
    #[error("Falha de E/S em {path}: {source}")]
    Io { path: String, source: io::Error },
    #[error("O workspace não pode ser exportado: {0}.")]
    Workspace(String),
    #[error(
        "A exportação falhou ({cause}) e não pôde ser desfeita. Os arquivos anteriores estão em {backup}."
    )]
    Rollback { cause: String, backup: String },
}

fn invalid(path: impl Into<String>, problem: impl Into<String>) -> FilesError {
    FilesError::Invalid {
        path: path.into(),
        problem: problem.into(),
    }
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> FilesError {
    let path = path.display().to_string();
    move |source| FilesError::Io { path, source }
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: String,
    layout: u64,
    /// Fica ligado só enquanto uma exportação troca os arquivos.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    incomplete: bool,
    active_environment: String,
    extra: BTreeMap<String, Value>,
    collections: Vec<String>,
    environments: Vec<String>,
    /// Arquivos criados pela exportação, os únicos que a próxima pode remover.
    files: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CollectionFile {
    collection: Map<String, Value>,
    folders: Vec<String>,
    requests: Vec<String>,
    /// Presentes só quando a ordem do modelo difere do percurso da árvore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder_order: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_order: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderFile {
    name: String,
    /// Ausente nas pastas que só existem no caminho de requisições.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<Map<String, Value>>,
    folders: Vec<String>,
    requests: Vec<String>,
}

type Rename<'a> = dyn FnMut(&Path, &Path) -> io::Result<()> + 'a;

impl Workspace {
    /// Grava o workspace, sem rascunhos, em um diretório novo ou em uma exportação anterior.
    /// Quem chama deve remover antes as credenciais.
    pub fn export_files(&self, directory: &Path) -> Result<(), FilesError> {
        export_with(self, directory, &mut |from, to| fs::rename(from, to))
    }

    /// Lê um diretório exportado. Qualquer inconsistência é erro e nada é importado.
    pub fn import_files(directory: &Path) -> Result<Self, FilesError> {
        import(directory)
    }
}

// Exportação

struct Export {
    files: BTreeMap<String, Vec<u8>>,
    manifest: Manifest,
}

/// Pasta em montagem: as declaradas e as implícitas.
struct Node<'a> {
    name: &'a str,
    folder: Option<&'a Folder>,
    children: Vec<Node<'a>>,
    requests: Vec<&'a Request>,
}

impl<'a> Node<'a> {
    fn new(name: &'a str) -> Self {
        Self {
            name,
            folder: None,
            children: Vec::new(),
            requests: Vec::new(),
        }
    }

    fn descend(&mut self, path: &'a str) -> &mut Self {
        let mut node = self;
        for segment in path.split(FOLDER_SEP) {
            let found = node.children.iter().position(|child| child.name == segment);
            let index = found.unwrap_or_else(|| {
                node.children.push(Node::new(segment));
                node.children.len() - 1
            });
            node = &mut node.children[index];
        }
        node
    }
}

/// IDs na ordem em que o percurso da árvore os encontra.
#[derive(Default)]
struct Traversal<'a> {
    folders: Vec<&'a str>,
    requests: Vec<&'a str>,
}

fn require_unique<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    kind: &str,
) -> Result<(), FilesError> {
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(FilesError::Workspace(format!(
                "ID de {kind} repetido ({id})"
            )));
        }
    }
    Ok(())
}

fn render(workspace: &Workspace) -> Result<Export, FilesError> {
    let collections = &workspace.collections;
    require_unique(collections.iter().map(|c| c.id.as_str()), "coleção")?;
    require_unique(
        collections
            .iter()
            .flat_map(|c| &c.folders)
            .map(|f| f.id.as_str()),
        "pasta",
    )?;
    require_unique(
        collections
            .iter()
            .flat_map(|c| &c.requests)
            .map(|r| r.id.as_str()),
        "requisição",
    )?;
    require_unique(
        workspace.environments.iter().map(|e| e.id.as_str()),
        "ambiente",
    )?;

    let mut files = BTreeMap::new();
    let collection_names = unique_names(collections.iter().map(|c| (&*c.name, &*c.id)));
    for (collection, name) in collections.iter().zip(&collection_names) {
        render_collection(collection, &format!("{COLLECTIONS}/{name}"), &mut files)?;
    }

    let environments = &workspace.environments;
    let environment_names: Vec<String> =
        unique_names(environments.iter().map(|e| (&*e.name, &*e.id)))
            .into_iter()
            .map(|name| format!("{name}.json"))
            .collect();
    for (environment, name) in environments.iter().zip(&environment_names) {
        files.insert(format!("{ENVIRONMENTS}/{name}"), encode(environment)?);
    }

    let extra = workspace
        .extra
        .iter()
        .filter(|(key, _)| {
            !matches!(
                key.as_str(),
                "drafts" | "version" | "collections" | "environments" | "active_environment"
            )
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let manifest = Manifest {
        format: FORMAT.into(),
        layout: LAYOUT,
        incomplete: false,
        active_environment: workspace.active_environment.clone(),
        extra,
        collections: collection_names,
        environments: environment_names,
        files: files.keys().cloned().collect(),
    };
    Ok(Export { files, manifest })
}

fn render_collection(
    collection: &Collection,
    directory: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), FilesError> {
    let mut root = Node::new("");
    for folder in &collection.folders {
        let node = root.descend(&folder.path);
        if node.folder.replace(folder).is_some() {
            return Err(FilesError::Workspace(format!(
                "a coleção {} declara duas pastas com o mesmo caminho",
                collection.id
            )));
        }
    }
    for request in &collection.requests {
        if request.folder.is_empty() {
            root.requests.push(request);
        } else {
            root.descend(&request.folder).requests.push(request);
        }
    }

    let mut traversal = Traversal::default();
    let (folders, requests) = render_node(&root, directory, files, &mut traversal)?;
    let order = |model: Vec<&str>, tree: &[&str]| {
        (model != tree).then(|| model.into_iter().map(str::to_owned).collect())
    };
    let mut fields = object(collection)?;
    fields.remove("folders");
    fields.remove("requests");
    let file = CollectionFile {
        collection: fields,
        folders,
        requests,
        folder_order: order(
            collection.folders.iter().map(|f| f.id.as_str()).collect(),
            &traversal.folders,
        ),
        request_order: order(
            collection.requests.iter().map(|r| r.id.as_str()).collect(),
            &traversal.requests,
        ),
    };
    files.insert(format!("{directory}/{COLLECTION_FILE}"), encode(&file)?);
    Ok(())
}

/// Grava as requisições e subpastas de `node` e devolve os nomes delas, em ordem.
fn render_node<'a>(
    node: &Node<'a>,
    directory: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
    traversal: &mut Traversal<'a>,
) -> Result<(Vec<String>, Vec<String>), FilesError> {
    let requests: Vec<String> = unique_names(
        node.requests
            .iter()
            .map(|r| (r.name.as_str(), r.id.as_str())),
    )
    .into_iter()
    .map(|name| format!("{name}.json"))
    .collect();
    for (request, name) in node.requests.iter().zip(&requests) {
        let mut fields = object(request)?;
        fields.remove("folder");
        files.insert(format!("{directory}/{name}"), encode(&fields)?);
        traversal.requests.push(&request.id);
    }

    let folders = unique_names(
        node.children
            .iter()
            .map(|child| (child.name, child.folder.map_or("", |f| f.id.as_str()))),
    );
    for (child, name) in node.children.iter().zip(&folders) {
        let path = format!("{directory}/{name}");
        let folder = match child.folder {
            Some(folder) => {
                traversal.folders.push(&folder.id);
                let mut fields = object(folder)?;
                fields.remove("path");
                Some(fields)
            }
            None => None,
        };
        let (folders, requests) = render_node(child, &path, files, traversal)?;
        let file = FolderFile {
            name: child.name.to_owned(),
            folder,
            folders,
            requests,
        };
        files.insert(format!("{path}/{FOLDER_FILE}"), encode(&file)?);
    }
    Ok((folders, requests))
}

fn object(value: &impl Serialize) -> Result<Map<String, Value>, FilesError> {
    match serde_json::to_value(value) {
        Ok(Value::Object(fields)) => Ok(fields),
        _ => Err(FilesError::Workspace("falha ao serializar".into())),
    }
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>, FilesError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|_| FilesError::Workspace("falha ao serializar".into()))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Nome legível e válido como arquivo nos sistemas usuais, sem extensão e sem pontos.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for character in name.chars() {
        // Sem os acentos combinantes, formas NFC e NFD não viram nomes que o macOS confunda.
        if ('\u{300}'..='\u{36f}').contains(&character) {
            continue;
        }
        let character = if character.is_alphanumeric() || character == '_' {
            character
        } else if slug.is_empty() || slug.ends_with('-') {
            continue;
        } else {
            '-'
        };
        if slug.len() + character.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        slug.push(character);
    }
    slug.truncate(slug.trim_end_matches('-').len());
    if slug.is_empty() {
        return "sem-nome".into();
    }
    let upper = slug.to_ascii_uppercase();
    let is_device = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            upper
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
        });
    if is_device {
        slug.insert(0, '_');
    }
    slug
}

/// Chave de comparação para sistemas de arquivos que ignoram maiúsculas.
fn fold(name: &str) -> String {
    name.chars()
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .collect()
}

/// Nomes dos itens `(nome, ID)` de um mesmo diretório. Todos os que colidem recebem o sufixo do
/// ID, para que o resultado não dependa da ordem.
fn unique_names<'a>(items: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    let items: Vec<(String, String)> = items
        .into_iter()
        .map(|(name, id)| {
            let id = id.chars().filter(char::is_ascii_alphanumeric).take(64);
            (slug(name), id.collect())
        })
        .collect();
    let short = |id: &str| id.chars().take(8).collect::<String>();
    let mut names_count: HashMap<String, usize> = HashMap::new();
    let mut short_count: HashMap<(String, String), usize> = HashMap::new();
    for (name, id) in &items {
        *names_count.entry(fold(name)).or_default() += 1;
        *short_count
            .entry((fold(name), fold(&short(id))))
            .or_default() += 1;
    }

    let mut used = HashSet::new();
    let mut names: Vec<Option<String>> = items
        .iter()
        .map(|(name, _)| {
            let key = fold(name);
            let reserved = matches!(key.as_str(), "myhttp" | "pasta" | "colecao" | "ambientes");
            (!reserved && names_count[&key] == 1).then(|| {
                used.insert(key);
                name.clone()
            })
        })
        .collect();
    for ((name, id), slot) in items.iter().zip(&mut names) {
        if slot.is_some() {
            continue;
        }
        let suffix = if short_count[&(fold(name), fold(&short(id)))] == 1 {
            short(id)
        } else {
            id.clone()
        };
        let base = if suffix.is_empty() {
            name.clone()
        } else {
            format!("{name}-{suffix}")
        };
        let mut candidate = base.clone();
        let mut counter = 1;
        // Sem ID (pasta implícita) ou com IDs equivalentes, resta numerar.
        while (suffix.is_empty() && counter == 1) || used.contains(&fold(&candidate)) {
            counter += 1;
            candidate = format!("{base}-{counter}");
        }
        used.insert(fold(&candidate));
        *slot = Some(candidate);
    }
    names.into_iter().flatten().collect()
}

fn export_with(
    workspace: &Workspace,
    directory: &Path,
    rename: &mut Rename<'_>,
) -> Result<(), FilesError> {
    let export = render(workspace)?;
    // Sem a barra final, um link simbólico não é seguido pela consulta abaixo.
    let directory: PathBuf = directory.components().collect();
    match fs::symlink_metadata(&directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create(&export, &directory, rename)
        }
        Err(error) => Err(io_error(&directory)(error)),
        Ok(metadata) => {
            require_directory(&metadata, &directory)?;
            update(export, &directory, rename)
        }
    }
}

fn require_directory(metadata: &Metadata, directory: &Path) -> Result<(), FilesError> {
    let problem = if metadata.file_type().is_symlink() {
        "é um link simbólico"
    } else if !metadata.is_dir() {
        "não é um diretório"
    } else {
        return Ok(());
    };
    Err(invalid(directory.display().to_string(), problem))
}

fn staging_in(parent: &Path) -> Result<TempDir, FilesError> {
    tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(parent)
        .map_err(io_error(parent))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), FilesError> {
    let write = || {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create_new(path)?;
        file.write_all(bytes)?;
        file.sync_all()
    };
    write().map_err(io_error(path))
}

/// Destino inexistente: monta tudo ao lado e publica com um único `rename`.
fn create(export: &Export, directory: &Path, rename: &mut Rename<'_>) -> Result<(), FilesError> {
    let parent = directory
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(io_error(parent))?;
    let staging = staging_in(parent)?;
    // O temporário é privado; o subdiretório publicado segue o umask do usuário.
    let root = staging.path().join("novo");
    fs::create_dir(&root).map_err(io_error(&root))?;
    for (path, bytes) in &export.files {
        write_file(&root.join(path), bytes)?;
    }
    write_file(&root.join(MANIFEST), &encode(&export.manifest)?)?;
    rename(&root, directory).map_err(io_error(directory))
}

/// Componente único de caminho que não sai do diretório nem é oculto.
fn is_safe_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', '\0'])
}

/// Caminho que a exportação pode ter criado.
fn is_exported_path(path: &str) -> bool {
    let components: Vec<&str> = path.split('/').collect();
    components.len() > 1
        && matches!(components[0], COLLECTIONS | ENVIRONMENTS)
        && components.iter().all(|component| is_safe_name(component))
        && path.ends_with(".json")
}

/// Consulta `relative` sem seguir links simbólicos. `None` quando não existe.
fn inspect(root: &Path, relative: &str) -> Result<Option<Metadata>, FilesError> {
    let mut path = root.to_path_buf();
    let mut components = relative.split('/').peekable();
    while let Some(component) = components.next() {
        path.push(component);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(&path)(error)),
        };
        if metadata.file_type().is_symlink() {
            return Err(invalid(
                relative,
                "o caminho passa por um link simbólico, que não é seguido",
            ));
        }
        if components.peek().is_none() {
            return Ok(Some(metadata));
        }
        if !metadata.is_dir() {
            return Err(invalid(
                relative,
                "há um arquivo onde deveria haver um diretório",
            ));
        }
    }
    Ok(None)
}

fn read_existing(root: &Path, relative: &str) -> Result<Option<Vec<u8>>, FilesError> {
    let Some(metadata) = inspect(root, relative)? else {
        return Ok(None);
    };
    if !metadata.is_file() {
        return Err(invalid(relative, "não é um arquivo regular"));
    }
    let path = root.join(relative);
    let bytes = fs::read(&path).map_err(io_error(&path))?;
    if let Some(line) = conflict_line(&bytes) {
        return Err(invalid(
            relative,
            format!("marcador de conflito do Git na linha {line}; resolva antes de continuar"),
        ));
    }
    Ok(Some(bytes))
}

/// O JSON indentado escapa quebras de linha, então um valor nunca começa uma linha assim.
fn conflict_line(bytes: &[u8]) -> Option<usize> {
    let markers: [&[u8]; 3] = [b"<<<<<<<", b"|||||||", b">>>>>>>"];
    bytes
        .split(|&byte| byte == b'\n')
        .position(|line| {
            markers.iter().any(|marker| line.starts_with(marker))
                || line.trim_ascii_end() == b"======="
        })
        .map(|index| index + 1)
}

/// Lê `myhttp.json` e confirma que ele é de uma exportação.
fn read_manifest(root: &Path) -> Result<(Manifest, Vec<u8>), FilesError> {
    let unrecognized = || {
        invalid(
            MANIFEST,
            format!(
                "{} não é uma exportação reconhecida do myhttp",
                root.display()
            ),
        )
    };
    let bytes = read_existing(root, MANIFEST)?.ok_or_else(unrecognized)?;
    let value: Value = parse_json(&bytes, MANIFEST)?;
    if value["format"] != FORMAT {
        return Err(unrecognized());
    }
    if value["layout"] != LAYOUT {
        return Err(invalid(MANIFEST, "versão do layout não suportada"));
    }
    let manifest = from_value(value, MANIFEST)?;
    Ok((manifest, bytes))
}

/// A mensagem do serde fica de fora porque pode citar valores.
fn parse_json<T: DeserializeOwned>(bytes: &[u8], path: &str) -> Result<T, FilesError> {
    serde_json::from_slice(bytes).map_err(|error| {
        invalid(
            path,
            format!(
                "JSON inválido na linha {}, coluna {}",
                error.line(),
                error.column()
            ),
        )
    })
}

fn from_value<T: DeserializeOwned>(value: Value, path: &str) -> Result<T, FilesError> {
    serde_json::from_value(value).map_err(|_| invalid(path, "campos ausentes ou incompatíveis"))
}

/// Como desfazer cada passo da troca.
enum Undo {
    Rename { from: PathBuf, to: PathBuf },
    RemoveDirectory(PathBuf),
    CreateDirectory(PathBuf),
}

struct Swap<'a, 'r> {
    target: &'a Path,
    staging: &'a Path,
    rename: &'a mut Rename<'r>,
    journal: Vec<Undo>,
}

impl Swap<'_, '_> {
    fn new_path(&self, relative: &str) -> PathBuf {
        self.staging.join("novo").join(relative)
    }

    fn old_path(&self, relative: &str) -> PathBuf {
        self.staging.join("anterior").join(relative)
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<(), FilesError> {
        (self.rename)(from, to).map_err(io_error(to))
    }

    fn run(
        &mut self,
        replaced: &[&str],
        written: &[&str],
        removed: &[&str],
    ) -> Result<(), FilesError> {
        // Primeiro o manifesto marcado como incompleto: se o processo morrer no meio, a
        // importação recusa o diretório e a próxima exportação ainda reconhece os arquivos.
        let manifest = self.target.join(MANIFEST);
        self.rename(&self.new_path("incompleto.json"), &manifest)?;
        self.journal.push(Undo::Rename {
            from: self.old_path(MANIFEST),
            to: manifest.clone(),
        });

        for relative in replaced {
            let (from, to) = (self.target.join(relative), self.old_path(relative));
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(io_error(parent))?;
            }
            self.rename(&from, &to)?;
            self.journal.push(Undo::Rename { from: to, to: from });
        }
        for relative in removed {
            self.prune(relative);
        }
        for relative in written {
            let to = self.target.join(relative);
            self.create_parents(relative)?;
            let from = self.new_path(relative);
            self.rename(&from, &to)?;
            self.journal.push(Undo::Rename { from: to, to: from });
        }
        self.rename(&self.new_path(MANIFEST), &manifest)
    }

    /// Apaga os diretórios que ficaram vazios. `remove_dir` preserva os que têm algo.
    fn prune(&mut self, relative: &str) {
        let mut relative = Path::new(relative);
        while let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
            let directory = self.target.join(parent);
            if fs::remove_dir(&directory).is_err() {
                return;
            }
            self.journal.push(Undo::CreateDirectory(directory));
            relative = parent;
        }
    }

    fn create_parents(&mut self, relative: &str) -> Result<(), FilesError> {
        let mut directory = self.target.to_path_buf();
        let mut components: Vec<&str> = relative.split('/').collect();
        components.pop();
        for component in components {
            directory.push(component);
            match fs::create_dir(&directory) {
                Ok(()) => self.journal.push(Undo::RemoveDirectory(directory.clone())),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_error(&directory)(error)),
            }
        }
        Ok(())
    }

    fn undo(&mut self) -> bool {
        let mut complete = true;
        while let Some(step) = self.journal.pop() {
            complete &= match step {
                Undo::Rename { from, to } => fs::rename(from, to),
                Undo::RemoveDirectory(path) => fs::remove_dir(path),
                Undo::CreateDirectory(path) => fs::create_dir(path),
            }
            .is_ok();
        }
        complete
    }
}

/// Destino que já é uma exportação: troca só o que mudou.
fn update(export: Export, directory: &Path, rename: &mut Rename<'_>) -> Result<(), FilesError> {
    let target = directory.canonicalize().map_err(io_error(directory))?;
    let (previous, previous_bytes) = read_manifest(&target)?;
    let owned: BTreeSet<&str> = previous.files.iter().map(String::as_str).collect();
    if let Some(path) = owned.iter().find(|path| !is_exported_path(path)) {
        return Err(invalid(
            MANIFEST,
            format!("a lista de arquivos tem um caminho inválido: {path}"),
        ));
    }
    if !previous.incomplete {
        let cited = cited_files(&target, &previous)?;
        check_file_list(&previous.files, &cited)?;
    }

    // Todas as verificações vêm antes da primeira alteração.
    let mut written = Vec::new();
    let mut replaced = Vec::new();
    for (path, bytes) in &export.files {
        match read_existing(&target, path)? {
            Some(_) if !owned.contains(path.as_str()) => {
                return Err(invalid(
                    path,
                    "já existe e não foi criado pela exportação; mova o arquivo antes de exportar",
                ));
            }
            Some(current) if current == *bytes => continue,
            Some(_) => replaced.push(path.as_str()),
            None => {}
        }
        written.push(path.as_str());
    }
    let mut removed = Vec::new();
    for &path in &owned {
        if !export.files.contains_key(path) && read_existing(&target, path)?.is_some() {
            removed.push(path);
        }
    }
    replaced.extend(&removed);

    let manifest = encode(&export.manifest)?;
    if written.is_empty() && replaced.is_empty() && manifest == previous_bytes {
        return Ok(());
    }

    let parent = target.parent().ok_or_else(|| {
        invalid(
            target.display().to_string(),
            "não é possível exportar na raiz do sistema",
        )
    })?;
    let staging = staging_in(parent)?;
    let mut files: Vec<String> = owned.iter().map(|path| (*path).to_owned()).collect();
    files.extend(export.files.keys().cloned());
    files.sort();
    files.dedup();
    let marker = Manifest {
        incomplete: true,
        files,
        format: FORMAT.into(),
        layout: LAYOUT,
        active_environment: export.manifest.active_environment.clone(),
        extra: export.manifest.extra.clone(),
        collections: export.manifest.collections.clone(),
        environments: export.manifest.environments.clone(),
    };

    let mut swap = Swap {
        target: &target,
        staging: staging.path(),
        rename,
        journal: Vec::new(),
    };
    for path in &written {
        write_file(&swap.new_path(path), &export.files[*path])?;
    }
    write_file(&swap.new_path(MANIFEST), &manifest)?;
    write_file(&swap.new_path("incompleto.json"), &encode(&marker)?)?;
    write_file(&swap.old_path(MANIFEST), &previous_bytes)?;

    let Err(error) = swap.run(&replaced, &written, &removed) else {
        return Ok(());
    };
    if swap.undo() {
        return Err(error);
    }
    Err(FilesError::Rollback {
        cause: error.to_string(),
        backup: staging.keep().join("anterior").display().to_string(),
    })
}

// Importação

/// Lê os arquivos listados, guardando quais foram usados e onde cada ID apareceu.
struct Reader<'a> {
    root: &'a Path,
    seen: HashSet<String>,
    ids: HashMap<(&'static str, String), String>,
}

fn read_listed<T: DeserializeOwned>(
    root: &Path,
    path: &str,
    seen: &mut HashSet<String>,
) -> Result<T, FilesError> {
    if !seen.insert(path.to_owned()) {
        return Err(invalid(path, "arquivo listado mais de uma vez"));
    }
    let bytes =
        read_existing(root, path)?.ok_or_else(|| invalid(path, "arquivo listado e ausente"))?;
    let value: Value = parse_json(&bytes, path)?;
    from_value(value, path)
}

/// Arquivos citados pelas coleções e ambientes do manifesto.
fn cited_files(root: &Path, manifest: &Manifest) -> Result<HashSet<String>, FilesError> {
    let mut cited = HashSet::new();
    for name in &manifest.collections {
        let base = child(COLLECTIONS, name)?;
        let path = format!("{base}/{COLLECTION_FILE}");
        let file: CollectionFile = read_listed(root, &path, &mut cited)?;
        collect_cited(root, &base, (&file.folders, &file.requests), &mut cited)?;
    }
    for name in &manifest.environments {
        let path = child(ENVIRONMENTS, name)?;
        if !cited.insert(path.clone()) {
            return Err(invalid(path, "arquivo listado mais de uma vez"));
        }
    }
    Ok(cited)
}

fn collect_cited(
    root: &Path,
    directory: &str,
    listed: (&[String], &[String]),
    cited: &mut HashSet<String>,
) -> Result<(), FilesError> {
    let (folders, requests) = listed;
    for name in requests {
        let path = child(directory, name)?;
        if !cited.insert(path.clone()) {
            return Err(invalid(path, "arquivo listado mais de uma vez"));
        }
    }
    for name in folders {
        let directory = child(directory, name)?;
        let path = format!("{directory}/{FOLDER_FILE}");
        let file: FolderFile = read_listed(root, &path, cited)?;
        collect_cited(root, &directory, (&file.folders, &file.requests), cited)?;
    }
    Ok(())
}

impl Reader<'_> {
    fn read<T: DeserializeOwned>(&mut self, path: &str) -> Result<T, FilesError> {
        read_listed(self.root, path, &mut self.seen)
    }

    fn claim(&mut self, kind: &'static str, id: &str, path: &str) -> Result<(), FilesError> {
        match self.ids.insert((kind, id.to_owned()), path.to_owned()) {
            Some(first) => Err(invalid(
                path,
                format!("ID de {kind} repetido ({id}), já usado em {first}"),
            )),
            None => Ok(()),
        }
    }

    /// Lê as requisições e subpastas listadas em um diretório.
    fn read_directory(
        &mut self,
        directory: &str,
        segments: &mut Vec<String>,
        listed: (&[String], &[String]),
        collection: &mut Collection,
    ) -> Result<(), FilesError> {
        let (folders, requests) = listed;
        for name in requests {
            let path = child(directory, name)?;
            let mut fields: Map<String, Value> = self.read(&path)?;
            if fields
                .insert("folder".into(), segments.join(FOLDER_SEP).into())
                .is_some()
            {
                return Err(invalid(
                    path,
                    "a pasta vem do diretório, não do campo folder",
                ));
            }
            let request: Request = from_value(Value::Object(fields), &path)?;
            self.claim("requisição", &request.id, &path)?;
            collection.requests.push(request);
        }
        for name in folders {
            let directory = child(directory, name)?;
            let path = format!("{directory}/{FOLDER_FILE}");
            let file: FolderFile = self.read(&path)?;
            segments.push(file.name);
            if let Some(mut fields) = file.folder {
                let folder_path = segments.join(FOLDER_SEP);
                if fields
                    .insert("path".into(), folder_path.clone().into())
                    .is_some()
                {
                    return Err(invalid(path, "o caminho vem do diretório, não de path"));
                }
                let folder: Folder = from_value(Value::Object(fields), &path)?;
                self.claim("pasta", &folder.id, &path)?;
                if collection.folders.iter().any(|f| f.path == folder_path) {
                    return Err(invalid(path, "duas pastas com o mesmo caminho"));
                }
                collection.folders.push(folder);
            }
            self.read_directory(
                &directory,
                segments,
                (&file.folders, &file.requests),
                collection,
            )?;
            segments.pop();
        }
        Ok(())
    }
}

fn child(directory: &str, name: &str) -> Result<String, FilesError> {
    if !is_safe_name(name) {
        return Err(invalid(
            directory,
            format!("nome inválido na lista: {name}"),
        ));
    }
    Ok(format!("{directory}/{name}"))
}

/// Aplica a ordem gravada, que precisa citar exatamente os itens lidos.
fn reorder<T>(
    items: Vec<T>,
    order: Option<Vec<String>>,
    id: impl Fn(&T) -> &str,
    path: &str,
) -> Result<Vec<T>, FilesError> {
    let Some(order) = order else {
        return Ok(items);
    };
    let mismatch = |id: &str| {
        invalid(
            path,
            format!("a ordem gravada não corresponde aos itens das pastas (ID {id})"),
        )
    };
    let mut by_id: HashMap<String, T> = items
        .into_iter()
        .map(|item| (id(&item).to_owned(), item))
        .collect();
    let mut ordered = Vec::with_capacity(order.len());
    for id in &order {
        ordered.push(by_id.remove(id).ok_or_else(|| mismatch(id))?);
    }
    match by_id.keys().min() {
        Some(missing) => Err(mismatch(missing)),
        None => Ok(ordered),
    }
}

/// A lista `files` precisa citar exatamente o que foi lido: a próxima exportação depende dela.
fn check_file_list(listed: &[String], read: &HashSet<String>) -> Result<(), FilesError> {
    let listed: BTreeSet<&str> = listed.iter().map(String::as_str).collect();
    let read: BTreeSet<&str> = read.iter().map(String::as_str).collect();
    if let Some(path) = listed.difference(&read).next() {
        return Err(invalid(
            *path,
            "listado em files de myhttp.json, mas ausente ou fora das coleções e ambientes",
        ));
    }
    match read.difference(&listed).next() {
        Some(path) => Err(invalid(*path, "falta na lista files de myhttp.json")),
        None => Ok(()),
    }
}

fn import(directory: &Path) -> Result<Workspace, FilesError> {
    let directory: PathBuf = directory.components().collect();
    let metadata = fs::symlink_metadata(&directory).map_err(io_error(&directory))?;
    require_directory(&metadata, &directory)?;
    let (manifest, _) = read_manifest(&directory)?;
    if manifest.incomplete {
        return Err(invalid(
            MANIFEST,
            "a última exportação não terminou; exporte novamente ou restaure pelo Git",
        ));
    }

    let mut reader = Reader {
        root: &directory,
        seen: HashSet::new(),
        ids: HashMap::new(),
    };
    let mut workspace = Workspace {
        active_environment: manifest.active_environment,
        extra: manifest.extra,
        ..Workspace::default()
    };
    for name in &manifest.collections {
        let base = child(COLLECTIONS, name)?;
        let path = format!("{base}/{COLLECTION_FILE}");
        let file: CollectionFile = reader.read(&path)?;
        let mut fields = file.collection;
        if fields.contains_key("folders")
            || fields
                .insert("requests".into(), Value::Array(Vec::new()))
                .is_some()
        {
            return Err(invalid(
                path,
                "as listas da coleção ficam fora de collection",
            ));
        }
        let mut collection: Collection = from_value(Value::Object(fields), &path)?;
        reader.claim("coleção", &collection.id, &path)?;
        reader.read_directory(
            &base,
            &mut Vec::new(),
            (&file.folders, &file.requests),
            &mut collection,
        )?;
        collection.folders = reorder(collection.folders, file.folder_order, |f| &f.id, &path)?;
        collection.requests = reorder(collection.requests, file.request_order, |r| &r.id, &path)?;
        workspace.collections.push(collection);
    }
    for name in &manifest.environments {
        let path = child(ENVIRONMENTS, name)?;
        let environment: Environment = reader.read(&path)?;
        reader.claim("ambiente", &environment.id, &path)?;
        workspace.environments.push(environment);
    }
    for base in [COLLECTIONS, ENVIRONMENTS] {
        reject_unlisted(&directory, base, &reader.seen)?;
    }
    check_file_list(&manifest.files, &reader.seen)?;
    if !workspace.active_environment.is_empty()
        && !workspace
            .environments
            .iter()
            .any(|environment| environment.id == workspace.active_environment)
    {
        return Err(invalid(
            MANIFEST,
            format!(
                "active_environment ({}) não existe entre os ambientes importados",
                workspace.active_environment
            ),
        ));
    }
    Ok(workspace)
}

/// Recusa JSON presente e não listado. Ocultos e outros tipos de arquivo são do usuário.
fn reject_unlisted(root: &Path, relative: &str, seen: &HashSet<String>) -> Result<(), FilesError> {
    let directory = root.join(relative);
    match fs::symlink_metadata(&directory) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(&directory)(error)),
    }
    let mut entries = fs::read_dir(&directory)
        .and_then(Iterator::collect::<io::Result<Vec<_>>>)
        .map_err(io_error(&directory))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = format!("{relative}/{name}");
        if entry.file_type().map_err(io_error(&entry.path()))?.is_dir() {
            reject_unlisted(root, &path, seen)?;
        } else if name.to_ascii_lowercase().ends_with(".json") && !seen.contains(&path) {
            return Err(invalid(path, "arquivo presente e não listado"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        let mut found = BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let content = if path.is_dir() {
                    pending.push(path.clone());
                    None
                } else {
                    Some(fs::read(&path).unwrap())
                };
                found.insert(path.strip_prefix(root).unwrap().to_path_buf(), content);
            }
        }
        found
    }

    fn workspace(url: &str, second: (&str, &str)) -> Workspace {
        let request = |id: &str, folder: &str| {
            serde_json::json!({
                "id": id, "name": id, "method": "GET", "url": url, "headers": "", "params": "",
                "body_type": "Nenhum", "body": "", "auth_type": "Nenhuma", "auth_name": "",
                "auth_value": "", "folder": folder
            })
        };
        serde_json::from_value(serde_json::json!({
            "collections": [{
                "id": "c", "name": "API", "variables": {},
                "requests": [request("um", "antiga"), request(second.0, second.1)]
            }],
            "environments": []
        }))
        .unwrap()
    }

    #[test]
    fn a_failure_at_any_step_restores_the_previous_export() {
        let before = workspace("https://antes.test", ("dois", "removida / interna"));
        let after = workspace("https://depois.test", ("tres", "nova / interna"));
        for failing in 1.. {
            let temporary = tempfile::tempdir().unwrap();
            let target = temporary.path().join("exportado");
            before.export_files(&target).unwrap();
            fs::write(target.join("colecoes/API/LEIAME.md"), "meu").unwrap();
            let original = snapshot(temporary.path());

            let mut calls = 0;
            let result = export_with(&after, &target, &mut |from, to| {
                calls += 1;
                if calls == failing {
                    return Err(io::Error::other("falha injetada"));
                }
                fs::rename(from, to)
            });

            if result.is_ok() {
                assert!(failing > 5, "a troca deveria ter vários passos");
                break;
            }
            assert!(
                matches!(result, Err(FilesError::Io { .. })),
                "passo {failing}"
            );
            assert!(snapshot(temporary.path()) == original, "passo {failing}");
        }
    }

    #[test]
    fn a_failed_first_export_leaves_nothing_behind() {
        let temporary = tempfile::tempdir().unwrap();
        let target = temporary.path().join("exportado");
        let workspace = workspace("https://antes.test", ("dois", ""));
        let result = export_with(&workspace, &target, &mut |_, _| {
            Err(io::Error::other("falha injetada"))
        });
        assert!(result.is_err());
        assert!(snapshot(temporary.path()).is_empty());
    }

    #[test]
    fn an_interrupted_export_is_refused_on_import_and_repaired_by_the_next_one() {
        let temporary = tempfile::tempdir().unwrap();
        let target = temporary.path().join("exportado");
        let before = workspace("https://antes.test", ("dois", "removida"));
        let after = workspace("https://depois.test", ("tres", "nova"));
        before.export_files(&target).unwrap();

        // Um pânico no meio simula o processo morrendo, sem nenhum desfazer.
        let interrupted = std::panic::catch_unwind(|| {
            let mut calls = 0;
            export_with(&after, &target, &mut |from, to| {
                calls += 1;
                assert!(calls < 6, "interrompido");
                fs::rename(from, to)
            })
        });
        assert!(interrupted.is_err());

        let error = Workspace::import_files(&target).unwrap_err().to_string();
        assert!(error.contains("não terminou"), "{error}");
        after.export_files(&target).unwrap();
        assert!(Workspace::import_files(&target).unwrap() == after);
    }

    #[test]
    fn names_are_valid_and_distinct_ignoring_case() {
        let names = unique_names([
            ("Listar", "aaaaaaaa1"),
            ("listar", "bbbbbbbb2"),
            ("CON", "3"),
            ("pasta", "4"),
            ("../..", "5"),
            ("  a:b*c?.json ", "6"),
        ]);
        assert_eq!(
            names,
            [
                "Listar-aaaaaaaa",
                "listar-bbbbbbbb",
                "_CON",
                "pasta-4",
                "sem-nome",
                "a-b-c-json"
            ]
        );
    }

    #[test]
    fn equal_id_prefixes_and_missing_ids_still_give_distinct_names() {
        let names = unique_names([
            ("x", "request-um"),
            ("x", "request-dois"),
            ("y", ""),
            ("Y", ""),
            ("x", "request-um"),
        ]);
        let distinct: HashSet<String> = names.iter().map(|name| fold(name)).collect();
        assert_eq!(distinct.len(), 5, "{names:?}");
        assert!(slug(&"ç".repeat(200)).len() <= MAX_NAME_BYTES);
    }
}
