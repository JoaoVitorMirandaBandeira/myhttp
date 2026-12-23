//! Mudanças de estrutura da árvore. Nome, caminho e ordem são regras do núcleo; aqui só
//! se escolhe a operação e se acompanha para onde cada requisição foi.

use std::collections::{HashMap, HashSet};

use myhttp_core::{OrganizeError, Workspace};

use super::{FOLDER_SEP, Node, Store, new_request, tree};

/// Item da árvore, identificado por ID. Uma pasta é a coleção mais o caminho, porque a
/// pasta que só existe no campo `folder` das requisições não tem ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeRef {
    Collection(String),
    Folder { collection: String, path: String },
    Request(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

/// Destino de "Mover para…"; pasta vazia é a raiz da coleção.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub collection: String,
    pub folder: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    NewCollection {
        name: String,
    },
    NewFolder {
        collection: String,
        parent: String,
        name: String,
    },
    /// Sem coleção, vai para a primeira, criada se não houver nenhuma.
    NewRequest {
        collection: Option<String>,
        folder: String,
    },
    Rename(NodeRef, String),
    Duplicate(NodeRef),
    Shift(NodeRef, Direction),
    Move {
        node: NodeRef,
        collection: String,
        folder: String,
        /// ID da próxima requisição na pasta, ou nenhuma para mover ao fim.
        before: Option<String>,
    },
    Delete(NodeRef),
}

/// Pasta que mudou de lugar: coleção e caminho antes e depois.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedFolder {
    pub from: (String, String),
    pub to: (String, String),
}

impl MovedFolder {
    /// Onde ficou um caminho que estava dentro da pasta movida.
    pub fn relocate(&self, collection: &str, path: &str) -> Option<(String, String)> {
        if collection != self.from.0 {
            return None;
        }
        let rest = path.strip_prefix(&self.from.1)?;
        (rest.is_empty() || rest.starts_with(FOLDER_SEP))
            .then(|| (self.to.0.clone(), format!("{}{rest}", self.to.1)))
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    slots: HashMap<(usize, usize), (usize, usize)>,
    pub changed: bool,
    pub created: Option<NodeRef>,
    pub moved: Option<MovedFolder>,
}

impl Outcome {
    /// Nova posição de uma requisição que estava em `slot`; ausente se foi excluída.
    pub fn slot(&self, slot: (usize, usize)) -> Option<(usize, usize)> {
        self.slots.get(&slot).copied()
    }
}

fn message(error: OrganizeError) -> String {
    error.to_string()
}

fn requests(workspace: &Workspace) -> impl Iterator<Item = ((usize, usize), &str)> {
    workspace
        .collections
        .iter()
        .enumerate()
        .flat_map(|(collection, item)| {
            item.requests
                .iter()
                .enumerate()
                .map(move |(index, request)| ((collection, index), request.id.as_str()))
        })
}

/// Posição da única requisição com o ID.
fn request_slot(workspace: &Workspace, id: &str) -> Result<(usize, usize), String> {
    let mut found = requests(workspace).filter(|(_, other)| *other == id);
    match (found.next(), found.next()) {
        (Some((slot, _)), None) => Ok(slot),
        (None, _) => Err(message(OrganizeError::RequestNotFound)),
        _ => Err(message(OrganizeError::AmbiguousRequest)),
    }
}

/// Com ID repetido não dá para saber para onde foi cada requisição aberta.
fn check_ids(workspace: &Workspace) -> Result<(), String> {
    let mut seen = HashSet::new();
    match requests(workspace).find(|(_, id)| !seen.insert(*id)) {
        Some((_, id)) => Err(format!(
            "Há requisições com o ID repetido (\"{id}\") no arquivo. Nada foi alterado; corrija os IDs para organizar as coleções."
        )),
        None => Ok(()),
    }
}

pub(super) fn collection_index(workspace: &Workspace, id: &str) -> Result<usize, String> {
    let mut found = workspace
        .collections
        .iter()
        .enumerate()
        .filter(|(_, collection)| collection.id == id);
    match (found.next(), found.next()) {
        (Some((index, _)), None) => Ok(index),
        (None, _) => Err(message(OrganizeError::CollectionNotFound)),
        _ => Err(message(OrganizeError::AmbiguousCollection)),
    }
}

/// O núcleo apara os trechos de um caminho; um caminho com espaços extras ou trecho vazio
/// seria gravado como outra pasta.
pub(super) fn check_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path
            .split(FOLDER_SEP)
            .all(|name| !name.is_empty() && name == name.trim())
    {
        Ok(())
    } else {
        Err(format!(
            "A pasta \"{path}\" tem espaços extras ou um trecho vazio. Renomeie a pasta antes."
        ))
    }
}

/// Declara as pastas implícitas, na ordem em que a árvore já as mostra. Sem isso, declarar
/// só uma a passaria à frente das irmãs, e uma pasta esvaziada sumiria. Implícitas são as
/// que só aparecem nas requisições e as ancestrais que faltam de uma pasta declarada.
pub(super) fn declare_folders(next: &mut Workspace, collection: &str) -> Result<(), String> {
    let listed = next.list_folders(collection).map_err(message)?;
    let index = collection_index(next, collection)?;
    let mut declared: HashSet<String> = next.collections[index]
        .folders
        .iter()
        .map(|folder| folder.path.clone())
        .collect();
    for folder in &listed {
        let mut path = parent_path(&folder.path);
        while !path.is_empty() {
            // As listadas ficam para o laço seguinte. Com espaços extras, o núcleo gravaria
            // a ancestral como outra pasta.
            if check_path(path).is_ok()
                && !listed.iter().any(|other| other.path == path)
                && declared.insert(path.to_owned())
            {
                next.create_folder(collection, path).map_err(message)?;
                // Antes das descendentes, para a cópia dela sair ao lado da original.
                let folders = &mut next.collections[index].folders;
                let first = folders.iter().position(|other| {
                    other
                        .path
                        .strip_prefix(path)
                        .is_some_and(|rest| rest.starts_with(FOLDER_SEP))
                });
                if let Some(first) = first {
                    folders[first..].rotate_right(1);
                }
            }
            path = parent_path(path);
        }
    }
    for folder in listed {
        if declared.contains(&folder.path) {
            continue;
        }
        match next.create_folder(collection, folder.path) {
            // Um trecho só de espaços não pode ser declarado e continua implícito.
            Ok(_) | Err(OrganizeError::EmptyName) => {}
            Err(error) => return Err(message(error)),
        }
    }
    Ok(())
}

fn folder_id(workspace: &Workspace, collection: &str, path: &str) -> Result<String, String> {
    workspace.collections[collection_index(workspace, collection)?]
        .folders
        .iter()
        .find(|folder| folder.path == path)
        .map(|folder| folder.id.clone())
        .ok_or_else(|| message(OrganizeError::FolderNotFound))
}

fn folder_path(workspace: &Workspace, id: &str) -> Option<String> {
    workspace
        .collections
        .iter()
        .flat_map(|collection| &collection.folders)
        .find(|folder| folder.id == id)
        .map(|folder| folder.path.clone())
}

fn parent_path(path: &str) -> &str {
    path.rsplit_once(FOLDER_SEP)
        .map_or("", |(parent, _)| parent)
}

/// Caminho que a árvore mostra para a pasta de uma requisição: trecho vazio some, como em
/// `Node::folder`. Um `"A / "` editado à mão cai em `A`, a mesma pasta na tela.
pub fn tree_path(folder: &str) -> String {
    folder
        .split(FOLDER_SEP)
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(FOLDER_SEP)
}

fn find<'a>(node: &'a Node, path: &str) -> Option<&'a Node> {
    if node.path == path {
        return Some(node);
    }
    node.folders.iter().find_map(|folder| find(folder, path))
}

/// Caminhos da pasta e das que estão dentro dela.
fn subtree(node: &Node) -> Vec<&str> {
    let mut paths = vec![node.path.as_str()];
    for folder in &node.folders {
        paths.extend(subtree(folder));
    }
    paths
}

/// Vizinhos a trocar: o segundo passa à frente do primeiro. Descer um item é subir o
/// seguinte.
fn swap(position: usize, length: usize, direction: Direction) -> Option<(usize, usize)> {
    match direction {
        Direction::Up => position.checked_sub(1).map(|above| (above, position)),
        Direction::Down => (position + 1 < length).then_some((position, position + 1)),
    }
}

fn shift_request(next: &mut Workspace, id: &str, direction: Direction) -> Result<(), String> {
    let (collection, index) = request_slot(next, id)?;
    let collection_id = next.collections[collection].id.clone();
    declare_folders(next, &collection_id)?;
    let items = &next.collections[collection].requests;
    let folder = items[index].folder.clone();
    check_path(&folder)?;
    let siblings: Vec<usize> = (0..items.len())
        .filter(|&other| items[other].folder == folder)
        .collect();
    let position = siblings.iter().position(|&other| other == index);
    let Some((above, below)) =
        position.and_then(|position| swap(position, siblings.len(), direction))
    else {
        return Ok(());
    };
    let moving = items[siblings[below]].id.clone();
    next.move_request(&moving, &collection_id, folder, Some(siblings[above]))
        .map_err(message)
}

/// A árvore ordena uma pasta pela primeira ocorrência dela ou de uma descendente, então a
/// subárvore inteira passa à frente da irmã.
fn shift_folder(
    next: &mut Workspace,
    collection: &str,
    path: &str,
    direction: Direction,
) -> Result<(), String> {
    declare_folders(next, collection)?;
    let index = collection_index(next, collection)?;
    let root = tree(&next.collections[index]);
    let parent = find(&root, parent_path(path)).ok_or("Pasta não encontrada.")?;
    let position = parent.folders.iter().position(|folder| folder.path == path);
    let Some((above, below)) =
        position.and_then(|position| swap(position, parent.folders.len(), direction))
    else {
        return Ok(());
    };
    let above = subtree(&parent.folders[above]);
    let below = subtree(&parent.folders[below]);
    let folders = &next.collections[index].folders;
    for folder in folders {
        check_path(&folder.path)?;
    }
    let anchor = folders
        .iter()
        .position(|folder| above.contains(&folder.path.as_str()))
        .ok_or("Pasta não encontrada.")?;
    let moving: Vec<(String, String)> = folders
        .iter()
        .filter(|folder| below.contains(&folder.path.as_str()))
        .map(|folder| (folder.id.clone(), parent_path(&folder.path).to_owned()))
        .collect();
    for (offset, (id, parent)) in moving.into_iter().enumerate() {
        let parent = (!parent.is_empty()).then_some(parent);
        next.move_folder(&id, collection, parent, Some(anchor + offset))
            .map_err(message)?;
    }
    Ok(())
}

/// Aplica a mudança e devolve o item criado e a pasta que mudou de lugar.
fn apply(
    next: &mut Workspace,
    change: &Change,
) -> Result<(Option<NodeRef>, Option<MovedFolder>), String> {
    let mut created = None;
    let mut moved = None;
    match change {
        Change::NewCollection { name } => {
            let id = next.create_collection(name.as_str()).map_err(message)?;
            created = Some(NodeRef::Collection(id));
        }
        Change::NewFolder {
            collection,
            parent,
            name,
        } => {
            // O nome é um trecho só; o separador criaria pastas aninhadas.
            if name.contains(FOLDER_SEP) {
                return Err(message(OrganizeError::InvalidFolderName));
            }
            check_path(parent)?;
            declare_folders(next, collection)?;
            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}{FOLDER_SEP}{name}")
            };
            let id = next.create_folder(collection, path).map_err(message)?;
            created = folder_path(next, &id).map(|path| NodeRef::Folder {
                collection: collection.clone(),
                path,
            });
        }
        Change::NewRequest { collection, folder } => {
            check_path(folder)?;
            let collection = match collection.clone().or_else(|| {
                next.collections
                    .first()
                    .map(|collection| collection.id.clone())
            }) {
                Some(collection) => collection,
                None => next.create_collection("Minha coleção").map_err(message)?,
            };
            let id = next
                .create_request(&collection, folder.as_str(), new_request())
                .map_err(message)?;
            created = Some(NodeRef::Request(id));
        }
        Change::Rename(NodeRef::Collection(id), name) => {
            next.rename_collection(id, name.as_str()).map_err(message)?;
        }
        Change::Rename(NodeRef::Folder { collection, path }, name) => {
            declare_folders(next, collection)?;
            let id = folder_id(next, collection, path)?;
            next.rename_folder(&id, name.as_str()).map_err(message)?;
            moved = folder_path(next, &id).map(|new| MovedFolder {
                from: (collection.clone(), path.clone()),
                to: (collection.clone(), new),
            });
        }
        Change::Rename(NodeRef::Request(id), name) => {
            next.rename_request(id, name.as_str()).map_err(message)?;
            rename_drafts(next, id)?;
        }
        Change::Duplicate(NodeRef::Collection(id)) => {
            let copy = next.duplicate_collection(id).map_err(message)?;
            created = Some(NodeRef::Collection(copy));
        }
        Change::Duplicate(NodeRef::Folder { collection, path }) => {
            declare_folders(next, collection)?;
            let id = folder_id(next, collection, path)?;
            let copy = next.duplicate_folder(&id).map_err(message)?;
            created = folder_path(next, &copy).map(|path| NodeRef::Folder {
                collection: collection.clone(),
                path,
            });
        }
        Change::Duplicate(NodeRef::Request(id)) => {
            let copy = next.duplicate_request(id).map_err(message)?;
            created = Some(NodeRef::Request(copy));
        }
        Change::Shift(NodeRef::Collection(id), direction) => {
            let index = collection_index(next, id)?;
            let to = match direction {
                Direction::Up => index.saturating_sub(1),
                Direction::Down => index + 1,
            };
            next.move_collection(id, to).map_err(message)?;
        }
        Change::Shift(NodeRef::Folder { collection, path }, direction) => {
            shift_folder(next, collection, path, *direction)?;
        }
        Change::Shift(NodeRef::Request(id), direction) => shift_request(next, id, *direction)?,
        Change::Move {
            node: NodeRef::Request(id),
            collection,
            folder,
            before,
        } => {
            check_path(folder)?;
            let (source, index) = request_slot(next, id)?;
            let target = collection_index(next, collection)?;
            let items = &next.collections[target].requests;
            // A pasta é comparada como a árvore a mostra: `"A / "` no arquivo é a pasta `A`.
            if source == target && tree_path(&items[index].folder) == *folder {
                let sibling = items[index + 1..]
                    .iter()
                    .find(|item| tree_path(&item.folder) == *folder);
                if before.as_ref() == Some(id) || before.as_ref() == sibling.map(|item| &item.id) {
                    return Ok((None, None));
                }
            }
            // O núcleo conta todas as pastas da coleção, já sem a requisição movida.
            let position = match before {
                Some(anchor) => Some(
                    items
                        .iter()
                        .filter(|item| item.id != *id)
                        .position(|item| item.id == *anchor && tree_path(&item.folder) == *folder)
                        .ok_or("A requisição de referência não está na pasta de destino.")?,
                ),
                None => None,
            };
            declare_folders(next, &next.collections[source].id.clone())?;
            if source != target {
                declare_folders(next, collection)?;
            }
            next.move_request(id, collection, folder.as_str(), position)
                .map_err(message)?;
        }
        Change::Move {
            node:
                NodeRef::Folder {
                    collection: source,
                    path,
                },
            collection,
            folder,
            ..
        } => {
            check_path(folder)?;
            declare_folders(next, source)?;
            declare_folders(next, collection)?;
            let id = folder_id(next, source, path)?;
            let parent = (!folder.is_empty()).then(|| folder.clone());
            next.move_folder(&id, collection, parent, None)
                .map_err(message)?;
            moved = folder_path(next, &id).map(|new| MovedFolder {
                from: (source.clone(), path.clone()),
                to: (collection.clone(), new),
            });
        }
        Change::Move {
            node: NodeRef::Collection(_),
            ..
        } => return Err("Uma coleção não fica dentro de outra.".to_owned()),
        Change::Delete(NodeRef::Collection(id)) => {
            next.delete_collection(id).map_err(message)?;
        }
        Change::Delete(NodeRef::Folder { collection, path }) => {
            declare_folders(next, collection)?;
            let id = folder_id(next, collection, path)?;
            next.delete_folder(&id).map_err(message)?;
        }
        Change::Delete(NodeRef::Request(id)) => {
            let (source, _) = request_slot(next, id)?;
            declare_folders(next, &next.collections[source].id.clone())?;
            next.delete_request(id).map_err(message)?;
        }
    }
    Ok((created, moved))
}

/// O rascunho guarda a requisição inteira; com o nome antigo, salvar desfaria a renomeação.
fn rename_drafts(next: &mut Workspace, id: &str) -> Result<(), String> {
    let (collection, index) = request_slot(next, id)?;
    let name = next.collections[collection].requests[index].name.clone();
    // Um campo `drafts` ilegível não impede renomear e fica como está.
    for mut draft in next.list_drafts().unwrap_or_default() {
        if draft.request.id == id {
            draft.request.name = name.clone();
            next.save_draft(draft).map_err(message)?;
        }
    }
    Ok(())
}

impl Store {
    /// Aplica a mudança e grava na hora. Só o que já está no arquivo é gravado.
    pub fn change(&mut self, change: &Change) -> Result<Outcome, String> {
        check_ids(&self.workspace)?;
        let mut next = self.workspace.clone();
        let (created, moved) = apply(&mut next, change)?;
        let after: HashMap<&str, (usize, usize)> =
            requests(&next).map(|(slot, id)| (id, slot)).collect();
        let slots = requests(&self.workspace)
            .filter_map(|(slot, id)| Some((slot, *after.get(id)?)))
            .collect();
        let changed = next != self.workspace;
        if changed {
            self.write(next)?;
        }
        Ok(Outcome {
            slots,
            changed,
            created,
            moved,
        })
    }

    /// Quantas requisições a exclusão do item apaga.
    pub fn removal_count(&self, node: &NodeRef) -> Result<usize, String> {
        check_ids(&self.workspace)?;
        let mut next = self.workspace.clone();
        apply(&mut next, &Change::Delete(node.clone()))?;
        Ok(requests(&self.workspace).count() - requests(&next).count())
    }

    /// Nome atual do item, se ele existir.
    pub fn node_name(&self, node: &NodeRef) -> Option<String> {
        match node {
            NodeRef::Collection(id) => {
                let index = collection_index(&self.workspace, id).ok()?;
                Some(self.workspace.collections[index].name.clone())
            }
            NodeRef::Folder { collection, path } => {
                let index = collection_index(&self.workspace, collection).ok()?;
                Some(find(&self.tree[index], path)?.name.clone())
            }
            NodeRef::Request(id) => {
                let (collection, index) = request_slot(&self.workspace, id).ok()?;
                Some(
                    self.workspace.collections[collection].requests[index]
                        .name
                        .clone(),
                )
            }
        }
    }

    /// Para onde o item pode ir: fora de onde está e, na pasta, fora dela mesma.
    pub fn destinations(&self, node: &NodeRef) -> Vec<Destination> {
        let excluded: Vec<(String, String)> = match node {
            NodeRef::Collection(_) => return Vec::new(),
            NodeRef::Request(id) => {
                let Ok((collection, index)) = request_slot(&self.workspace, id) else {
                    return Vec::new();
                };
                let collection = &self.workspace.collections[collection];
                vec![(
                    collection.id.clone(),
                    tree_path(&collection.requests[index].folder),
                )]
            }
            NodeRef::Folder { collection, path } => {
                let Ok(index) = collection_index(&self.workspace, collection) else {
                    return Vec::new();
                };
                let Some(folder) = find(&self.tree[index], path) else {
                    return Vec::new();
                };
                subtree(folder)
                    .into_iter()
                    .chain([parent_path(path)])
                    .map(|path| (collection.clone(), path.to_owned()))
                    .collect()
            }
        };
        let mut destinations = Vec::new();
        for (collection, root) in self.workspace.collections.iter().zip(&self.tree) {
            for folder in subtree(root) {
                if excluded
                    .iter()
                    .any(|(id, path)| *id == collection.id && path == folder)
                {
                    continue;
                }
                destinations.push(Destination {
                    collection: collection.id.clone(),
                    folder: folder.to_owned(),
                    label: if folder.is_empty() {
                        collection.name.clone()
                    } else {
                        format!("{}{FOLDER_SEP}{folder}", collection.name)
                    },
                });
            }
        }
        destinations
    }
}
