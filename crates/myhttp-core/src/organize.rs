use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::workspace::{AuthType, Collection, Folder, Request, Workspace, new_id};

const FOLDER_SEP: &str = " / ";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum OrganizeError {
    #[error("Coleção não encontrada.")]
    CollectionNotFound,
    #[error("O ID da coleção é ambíguo.")]
    AmbiguousCollection,
    #[error("Requisição não encontrada.")]
    RequestNotFound,
    #[error("O ID da requisição é ambíguo.")]
    AmbiguousRequest,
    #[error("Pasta não encontrada.")]
    FolderNotFound,
    #[error("O ID da pasta é ambíguo.")]
    AmbiguousFolder,
    #[error("Rascunho não encontrado.")]
    DraftNotFound,
    #[error("O ID do rascunho é ambíguo.")]
    AmbiguousDraft,
    #[error("O nome não pode ser vazio.")]
    EmptyName,
    #[error("O nome da pasta não pode conter \" / \".")]
    InvalidFolderName,
    #[error("Já existe uma pasta com esse caminho.")]
    FolderPathConflict,
    #[error("Não é possível mover uma pasta para dentro de si mesma.")]
    FolderMoveIntoItself,
    #[error("O campo drafts do workspace não é uma lista.")]
    InvalidDrafts,
    #[error("O rascunho não tem um destino válido.")]
    DraftTargetMissing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub id: String,
    pub collection_id: Option<String>,
    pub request: Request,
}

#[derive(Clone)]
struct DraftEntry {
    value: serde_json::Value,
    recognized: Option<Draft>,
}

impl Workspace {
    pub fn create_collection(&mut self, name: impl Into<String>) -> Result<String, OrganizeError> {
        let name = normalize_name(name)?;
        let id = new_id();
        self.collections.push(Collection {
            headers: String::new(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            id: id.clone(),
            name,
            folders: Vec::new(),
            requests: Vec::new(),
            variables: BTreeMap::new(),
            extra: BTreeMap::new(),
        });
        Ok(id)
    }

    pub fn rename_collection(
        &mut self,
        id: &str,
        name: impl Into<String>,
    ) -> Result<(), OrganizeError> {
        let name = normalize_name(name)?;
        let index = self.single_collection_index(id)?;
        self.collections[index].name = name;
        Ok(())
    }

    pub fn duplicate_collection(&mut self, id: &str) -> Result<String, OrganizeError> {
        let index = self.single_collection_index(id)?;
        let mut copy = self.collections[index].clone();
        copy.id = new_id();
        copy.name = format!("{} (cópia)", copy.name);
        for folder in &mut copy.folders {
            folder.id = new_id();
        }
        for request in &mut copy.requests {
            request.id = new_id();
        }
        let new_id = copy.id.clone();
        self.collections.insert(index + 1, copy);
        Ok(new_id)
    }

    /// Move coleções/pastas/requisições usando índice final na lista após remover o item (limitado ao tamanho).
    pub fn move_collection(&mut self, id: &str, to_index: usize) -> Result<(), OrganizeError> {
        let from = self.single_collection_index(id)?;
        let item = self.collections.remove(from);
        let to = to_index.min(self.collections.len());
        self.collections.insert(to, item);
        Ok(())
    }

    pub fn delete_collection(&mut self, id: &str) -> Result<(), OrganizeError> {
        let index = self.single_collection_index(id)?;
        let entries = self.drafts_after_removal(Some(id), |col, _| col == index)?;
        self.collections.remove(index);
        self.write_drafts(entries);
        Ok(())
    }

    pub fn create_folder(
        &mut self,
        collection_id: &str,
        path: impl Into<String>,
    ) -> Result<String, OrganizeError> {
        let path = self.folder_path(collection_id, path.into())?;
        let col = self.single_collection_index(collection_id)?;
        if self.collections[col].folders.iter().any(|f| f.path == path) {
            return Err(OrganizeError::FolderPathConflict);
        }
        // Caminho implícito (só em Request.folder) passa a ser declarado.
        let id = new_id();
        self.collections[col].folders.push(Folder {
            headers: String::new(),
            variables: Default::default(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            id: id.clone(),
            path,
            extra: BTreeMap::new(),
        });
        Ok(id)
    }

    pub fn rename_folder(
        &mut self,
        folder_id: &str,
        new_name: impl Into<String>,
    ) -> Result<(), OrganizeError> {
        let new_name = normalize_folder_name(new_name)?;
        let (col, idx) = self.single_folder_index(folder_id)?;
        let old_path = self.collections[col].folders[idx].path.clone();
        let new_path = replace_last_segment(&old_path, &new_name);
        if old_path == new_path {
            return Ok(());
        }
        self.validate_folder_move(col, col, &old_path, &new_path)?;
        self.apply_folder_path_change(col, &old_path, &new_path);
        Ok(())
    }

    pub fn duplicate_folder(&mut self, folder_id: &str) -> Result<String, OrganizeError> {
        let (col, idx) = self.single_folder_index(folder_id)?;
        let old_path = self.collections[col].folders[idx].path.clone();
        let copy_path = next_duplicate_folder_path(&self.collections[col], &old_path);

        let mut folder_copies = Vec::new();
        let mut new_root_id = None;
        for folder in &self.collections[col].folders {
            if is_same_or_descendant(&folder.path, &old_path) {
                let mut copy = folder.clone();
                copy.id = new_id();
                copy.path = remap_path(&folder.path, &old_path, &copy_path);
                if folder.path == old_path {
                    new_root_id = Some(copy.id.clone());
                }
                folder_copies.push(copy);
            }
        }
        let mut request_copies = Vec::new();
        for request in &self.collections[col].requests {
            if is_same_or_descendant(&request.folder, &old_path) {
                let mut copy = request.clone();
                copy.id = new_id();
                copy.folder = remap_path(&request.folder, &old_path, &copy_path);
                request_copies.push(copy);
            }
        }
        let new_root_id = new_root_id.ok_or(OrganizeError::FolderNotFound)?;

        let collection = &mut self.collections[col];
        let insert_folder_at = idx + 1;
        collection
            .folders
            .splice(insert_folder_at..insert_folder_at, folder_copies);
        let mut last_req_pos = None;
        for (i, req) in collection.requests.iter().enumerate() {
            if is_same_or_descendant(&req.folder, &old_path) {
                last_req_pos = Some(i);
            }
        }
        let insert_req_at = last_req_pos
            .map(|i| i + 1)
            .unwrap_or(collection.requests.len());
        collection
            .requests
            .splice(insert_req_at..insert_req_at, request_copies);
        Ok(new_root_id)
    }

    pub fn move_folder(
        &mut self,
        folder_id: &str,
        target_collection_id: &str,
        new_parent_path: Option<String>,
        new_index: Option<usize>,
    ) -> Result<(), OrganizeError> {
        let new_parent_path = match new_parent_path {
            Some(path) => Some(self.folder_path(target_collection_id, path)?),
            None => None,
        };
        let (src_col, src_idx) = self.single_folder_index(folder_id)?;
        let dst_col = self.single_collection_index(target_collection_id)?;
        let old_path = self.collections[src_col].folders[src_idx].path.clone();
        let name = last_segment(&old_path).to_owned();
        let new_path = match &new_parent_path {
            Some(parent) if !parent.is_empty() => format!("{parent}{FOLDER_SEP}{name}"),
            _ => name,
        };

        if src_col == dst_col && old_path == new_path {
            let item = self.collections[src_col].folders.remove(src_idx);
            let to = new_index
                .unwrap_or(self.collections[src_col].folders.len())
                .min(self.collections[src_col].folders.len());
            self.collections[src_col].folders.insert(to, item);
            return Ok(());
        }
        if src_col == dst_col && is_same_or_descendant(&new_path, &old_path) {
            return Err(OrganizeError::FolderMoveIntoItself);
        }

        self.validate_folder_move(src_col, dst_col, &old_path, &new_path)?;

        // A pasta movida vai à frente das descendentes, que mantêm a ordem relativa.
        let source = &mut self.collections[src_col];
        let root = source.folders.remove(src_idx);
        let (descendants, staying_folders): (Vec<_>, Vec<_>) = std::mem::take(&mut source.folders)
            .into_iter()
            .partition(|f| is_same_or_descendant(&f.path, &old_path));
        let (mut moving_requests, staying_requests): (Vec<_>, Vec<_>) =
            std::mem::take(&mut source.requests)
                .into_iter()
                .partition(|r| is_same_or_descendant(&r.folder, &old_path));
        source.folders = staying_folders;
        source.requests = staying_requests;

        let mut moving_folders = vec![root];
        moving_folders.extend(descendants);
        for folder in &mut moving_folders {
            folder.path = remap_path(&folder.path, &old_path, &new_path);
        }
        for request in &mut moving_requests {
            request.folder = remap_path(&request.folder, &old_path, &new_path);
        }

        // A origem já ficou só com o que não se move, então vale também para a mesma coleção.
        let dst = &mut self.collections[dst_col];
        let to = new_index
            .unwrap_or(dst.folders.len())
            .min(dst.folders.len());
        dst.folders.splice(to..to, moving_folders);
        dst.requests.extend(moving_requests);
        Ok(())
    }

    pub fn delete_folder(&mut self, folder_id: &str) -> Result<(), OrganizeError> {
        let (col, idx) = self.single_folder_index(folder_id)?;
        let path = self.collections[col].folders[idx].path.clone();
        let entries = self.drafts_after_removal(None, |ci, r| {
            ci == col && is_same_or_descendant(&r.folder, &path)
        })?;
        let collection = &mut self.collections[col];
        collection
            .folders
            .retain(|f| !is_same_or_descendant(&f.path, &path));
        collection
            .requests
            .retain(|r| !is_same_or_descendant(&r.folder, &path));
        self.write_drafts(entries);
        Ok(())
    }

    pub fn create_request(
        &mut self,
        collection_id: &str,
        folder: impl Into<String>,
        mut request: Request,
    ) -> Result<String, OrganizeError> {
        let folder = self.request_folder(collection_id, folder.into())?;
        request.name = normalize_name(request.name.clone())?;
        let col = self.single_collection_index(collection_id)?;
        if request.id.is_empty() {
            request.id = new_id();
        } else if self.request_id_exists(&request.id) {
            return Err(OrganizeError::AmbiguousRequest);
        }
        request.folder = folder;
        let id = request.id.clone();
        self.collections[col].requests.push(request);
        Ok(id)
    }

    pub fn rename_request(
        &mut self,
        request_id: &str,
        name: impl Into<String>,
    ) -> Result<(), OrganizeError> {
        let name = normalize_name(name)?;
        let (col, idx) = self.single_request_index(request_id)?;
        self.collections[col].requests[idx].name = name;
        Ok(())
    }

    pub fn duplicate_request(&mut self, request_id: &str) -> Result<String, OrganizeError> {
        let (col, idx) = self.single_request_index(request_id)?;
        let mut copy = self.collections[col].requests[idx].clone();
        copy.id = new_id();
        copy.name = format!("{} (cópia)", copy.name);
        let id = copy.id.clone();
        self.collections[col].requests.insert(idx + 1, copy);
        Ok(id)
    }

    pub fn move_request(
        &mut self,
        request_id: &str,
        target_collection_id: &str,
        folder: impl Into<String>,
        new_index: Option<usize>,
    ) -> Result<(), OrganizeError> {
        let folder = self.request_folder(target_collection_id, folder.into())?;
        let (src_col, src_idx) = self.single_request_index(request_id)?;
        let dst_col = self.single_collection_index(target_collection_id)?;
        let mut request = self.collections[src_col].requests.remove(src_idx);
        request.folder = folder;
        let dst = &mut self.collections[dst_col];
        let to = new_index
            .unwrap_or(dst.requests.len())
            .min(dst.requests.len());
        dst.requests.insert(to, request);
        Ok(())
    }

    pub fn delete_request(&mut self, request_id: &str) -> Result<(), OrganizeError> {
        let (col, idx) = self.single_request_index(request_id)?;
        let entries = self.drafts_after_removal(None, |_, r| r.id == request_id)?;
        self.collections[col].requests.remove(idx);
        self.write_drafts(entries);
        Ok(())
    }

    // Drafts

    pub fn list_drafts(&self) -> Result<Vec<Draft>, OrganizeError> {
        Ok(self
            .read_drafts()?
            .into_iter()
            .filter_map(|e| e.recognized)
            .collect())
    }

    pub fn save_draft(&mut self, draft: Draft) -> Result<(), OrganizeError> {
        let mut entries = self.read_drafts()?;
        let count = entries
            .iter()
            .filter(|e| e.recognized.as_ref().is_some_and(|d| d.id == draft.id))
            .count();
        if count > 1 {
            return Err(OrganizeError::AmbiguousDraft);
        }
        let mut found = false;
        for entry in &mut entries {
            if entry.recognized.as_ref().is_some_and(|d| d.id == draft.id) {
                entry.value = merge_draft_value(&entry.value, &draft);
                entry.recognized = Some(draft.clone());
                found = true;
                break;
            }
        }
        if !found {
            entries.push(DraftEntry {
                value: draft_to_value(&draft),
                recognized: Some(draft),
            });
        }
        self.write_drafts(entries);
        Ok(())
    }

    pub fn discard_draft(&mut self, draft_id: &str) -> Result<(), OrganizeError> {
        let entries = self.read_drafts()?;
        let count = entries
            .iter()
            .filter(|e| e.recognized.as_ref().is_some_and(|d| d.id == draft_id))
            .count();
        if count == 0 {
            return Err(OrganizeError::DraftNotFound);
        }
        if count > 1 {
            return Err(OrganizeError::AmbiguousDraft);
        }
        let filtered: Vec<_> = entries
            .into_iter()
            .filter(|e| !e.recognized.as_ref().is_some_and(|d| d.id == draft_id))
            .collect();
        self.write_drafts(filtered);
        Ok(())
    }

    pub fn apply_draft(&mut self, draft_id: &str) -> Result<(), OrganizeError> {
        let entries = self.read_drafts()?;
        let mut matches = entries
            .iter()
            .filter(|e| e.recognized.as_ref().is_some_and(|d| d.id == draft_id));
        let Some(entry) = matches.next() else {
            return Err(OrganizeError::DraftNotFound);
        };
        if matches.next().is_some() {
            return Err(OrganizeError::AmbiguousDraft);
        }
        let draft = entry.recognized.clone().expect("recognized");

        let target_existing = self.request_index(&draft.request.id)?;
        let target_collection = if target_existing.is_none() {
            let collection_id = draft
                .collection_id
                .clone()
                .ok_or(OrganizeError::DraftTargetMissing)?;
            Some(self.single_collection_index(&collection_id)?)
        } else {
            None
        };
        let mut updated_entries = entries;
        updated_entries.retain(|e| !e.recognized.as_ref().is_some_and(|d| d.id == draft_id));

        if let Some((col, idx)) = target_existing {
            let original_id = self.collections[col].requests[idx].id.clone();
            let original_folder = self.collections[col].requests[idx].folder.clone();
            let mut updated = draft.request.clone();
            updated.id = original_id;
            updated.folder = original_folder;
            self.collections[col].requests[idx] = updated;
        } else {
            let col = target_collection.expect("resolved");
            let mut request = draft.request.clone();
            request.name = normalize_name(request.name.clone())?;
            if request.id.is_empty() {
                request.id = new_id();
            }
            self.collections[col].requests.push(request);
        }
        self.write_drafts(updated_entries);
        Ok(())
    }

    fn read_drafts(&self) -> Result<Vec<DraftEntry>, OrganizeError> {
        let Some(value) = self.extra.get("drafts") else {
            return Ok(Vec::new());
        };
        let arr = value.as_array().ok_or(OrganizeError::InvalidDrafts)?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let recognized = parse_draft(item);
            out.push(DraftEntry {
                value: item.clone(),
                recognized,
            });
        }
        Ok(out)
    }

    fn write_drafts(&mut self, entries: Vec<DraftEntry>) {
        if entries.is_empty() {
            self.extra.remove("drafts");
        } else {
            let values: Vec<serde_json::Value> = entries.into_iter().map(|e| e.value).collect();
            self.extra
                .insert("drafts".into(), serde_json::Value::Array(values));
        }
    }

    /// Calcula, antes da exclusão, os rascunhos que sobram. O alvo de um rascunho é a requisição
    /// de mesmo ID na coleção `collection_id` dele; se não houver ali, a de mesmo ID em qualquer
    /// coleção. O rascunho sai quando o alvo é excluído. Sem alvo (requisição nova), sai só quando
    /// a coleção dele é excluída.
    fn drafts_after_removal(
        &self,
        collection_id: Option<&str>,
        is_removed: impl Fn(usize, &Request) -> bool,
    ) -> Result<Vec<DraftEntry>, OrganizeError> {
        // Entradas desconhecidas são sempre mantidas.
        let mut entries = self.read_drafts()?;
        entries.retain(|e| {
            e.recognized.as_ref().is_none_or(|d| {
                let mut targets: Vec<(usize, &Request)> = self
                    .collections
                    .iter()
                    .enumerate()
                    .flat_map(|(ci, c)| c.requests.iter().map(move |r| (ci, r)))
                    .filter(|(_, r)| r.id == d.request.id)
                    .collect();
                let is_own = |ci: usize| {
                    d.collection_id.as_deref() == Some(self.collections[ci].id.as_str())
                };
                if targets.iter().any(|&(ci, _)| is_own(ci)) {
                    targets.retain(|&(ci, _)| is_own(ci));
                }
                if targets.is_empty() {
                    return collection_id.is_none_or(|c| d.collection_id.as_deref() != Some(c));
                }
                // Com IDs repetidos no mesmo alvo, basta um sobreviver para manter o rascunho.
                targets.iter().any(|&(ci, r)| !is_removed(ci, r))
            })
        });
        Ok(entries)
    }

    fn single_collection_index(&self, id: &str) -> Result<usize, OrganizeError> {
        let mut found = None;
        for (i, c) in self.collections.iter().enumerate() {
            if c.id == id {
                if found.is_some() {
                    return Err(OrganizeError::AmbiguousCollection);
                }
                found = Some(i);
            }
        }
        found.ok_or(OrganizeError::CollectionNotFound)
    }

    fn single_folder_index(&self, folder_id: &str) -> Result<(usize, usize), OrganizeError> {
        let mut found = None;
        for (ci, c) in self.collections.iter().enumerate() {
            for (fi, f) in c.folders.iter().enumerate() {
                if f.id == folder_id {
                    if found.is_some() {
                        return Err(OrganizeError::AmbiguousFolder);
                    }
                    found = Some((ci, fi));
                }
            }
        }
        found.ok_or(OrganizeError::FolderNotFound)
    }

    fn single_request_index(&self, request_id: &str) -> Result<(usize, usize), OrganizeError> {
        self.request_index(request_id)?
            .ok_or(OrganizeError::RequestNotFound)
    }

    fn request_index(&self, request_id: &str) -> Result<Option<(usize, usize)>, OrganizeError> {
        let mut found = None;
        for (ci, c) in self.collections.iter().enumerate() {
            for (ri, r) in c.requests.iter().enumerate() {
                if r.id == request_id {
                    if found.is_some() {
                        return Err(OrganizeError::AmbiguousRequest);
                    }
                    found = Some((ci, ri));
                }
            }
        }
        Ok(found)
    }

    fn request_id_exists(&self, request_id: &str) -> bool {
        self.collections
            .iter()
            .flat_map(|c| c.requests.iter())
            .any(|r| r.id == request_id)
    }

    /// Lista pastas declaradas e, depois, pastas implícitas (citadas só por `Request.folder`) na ordem da primeira ocorrência.
    /// Pastas implícitas retornam `id` vazio; use `create_folder` para declará-las.
    pub fn list_folders(&self, collection_id: &str) -> Result<Vec<Folder>, OrganizeError> {
        let col = self.single_collection_index(collection_id)?;
        let collection = &self.collections[col];
        let mut out = collection.folders.clone();
        let mut seen: BTreeSet<String> = out.iter().map(|f| f.path.clone()).collect();
        for request in &collection.requests {
            if request.folder.is_empty() {
                continue;
            }
            let mut current = String::new();
            for segment in request.folder.split(FOLDER_SEP) {
                if segment.is_empty() {
                    continue;
                }
                if current.is_empty() {
                    current.push_str(segment);
                } else {
                    current.push_str(FOLDER_SEP);
                    current.push_str(segment);
                }
                if seen.insert(current.clone()) {
                    out.push(Folder {
                        headers: String::new(),
                        variables: Default::default(),
                        auth_type: AuthType::Inherit,
                        auth_name: String::new(),
                        auth_value: String::new(),
                        id: String::new(),
                        path: current.clone(),
                        extra: BTreeMap::new(),
                    });
                }
            }
        }
        Ok(out)
    }

    /// Caminho de pasta digitado, sem descartar espaços do que já está listado na coleção: o
    /// caminho inteiro ou, se não houver, o maior ancestral. O restante é normalizado.
    fn folder_path(&self, collection_id: &str, path: String) -> Result<String, OrganizeError> {
        let normalized = normalize_folder_path(path.as_str())?;
        Ok(self.keep_listed(collection_id, &path).unwrap_or(normalized))
    }

    /// Como `folder_path`, para a pasta de uma requisição: texto em branco indica a raiz.
    fn request_folder(&self, collection_id: &str, path: String) -> Result<String, OrganizeError> {
        if path.trim().is_empty() {
            return Ok(String::new());
        }
        match self.keep_listed(collection_id, &path) {
            Some(kept) => Ok(kept),
            None => normalize_folder_field(path),
        }
    }

    fn keep_listed(&self, collection_id: &str, path: &str) -> Option<String> {
        let listed: BTreeSet<String> = self
            .list_folders(collection_id)
            .ok()?
            .into_iter()
            .map(|folder| folder.path)
            .collect();
        if listed.contains(path) {
            return Some(path.to_owned());
        }
        let segments: Vec<&str> = path.split(FOLDER_SEP).collect();
        (1..segments.len()).rev().find_map(|split| {
            let (ancestor, rest) = segments.split_at(split);
            let ancestor = ancestor.join(FOLDER_SEP);
            let rest: Vec<&str> = rest.iter().map(|segment| segment.trim()).collect();
            (listed.contains(&ancestor) && rest.iter().all(|segment| !segment.is_empty()))
                .then(|| format!("{ancestor}{FOLDER_SEP}{}", rest.join(FOLDER_SEP)))
        })
    }

    fn validate_folder_move(
        &self,
        src_col: usize,
        dst_col: usize,
        old_path: &str,
        new_path: &str,
    ) -> Result<(), OrganizeError> {
        let moving = (src_col == dst_col).then_some(old_path);
        if folder_path_is_taken(&self.collections[dst_col], moving, new_path) {
            return Err(OrganizeError::FolderPathConflict);
        }
        Ok(())
    }

    fn apply_folder_path_change(&mut self, col: usize, old_path: &str, new_path: &str) {
        let collection = &mut self.collections[col];
        for folder in &mut collection.folders {
            if is_same_or_descendant(&folder.path, old_path) {
                folder.path = remap_path(&folder.path, old_path, new_path);
            }
        }
        for request in &mut collection.requests {
            if is_same_or_descendant(&request.folder, old_path) {
                request.folder = remap_path(&request.folder, old_path, new_path);
            }
        }
    }
}

fn parse_draft(value: &serde_json::Value) -> Option<Draft> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?.to_owned();
    let collection_id = match obj.get("collection_id") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(_) => return None,
    };
    let request_value = obj.get("request")?.clone();
    let request: Request = serde_json::from_value(request_value).ok()?;
    Some(Draft {
        id,
        collection_id,
        request,
    })
}

fn draft_to_value(draft: &Draft) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), serde_json::Value::String(draft.id.clone()));
    if let Some(cid) = &draft.collection_id {
        obj.insert(
            "collection_id".into(),
            serde_json::Value::String(cid.clone()),
        );
    }
    obj.insert(
        "request".into(),
        serde_json::to_value(&draft.request).expect("request serializável"),
    );
    serde_json::Value::Object(obj)
}

fn normalize_name(name: impl Into<String>) -> Result<String, OrganizeError> {
    let name = name.into().trim().to_owned();
    if name.is_empty() {
        return Err(OrganizeError::EmptyName);
    }
    Ok(name)
}

fn normalize_folder_name(name: impl Into<String>) -> Result<String, OrganizeError> {
    let name = normalize_name(name)?;
    if name.contains(FOLDER_SEP) {
        return Err(OrganizeError::InvalidFolderName);
    }
    Ok(name)
}

fn normalize_folder_path(path: impl Into<String>) -> Result<String, OrganizeError> {
    let path = path.into();
    let segments: Vec<&str> = path.split(FOLDER_SEP).map(str::trim).collect();
    if segments.is_empty() || segments.iter().any(|s| s.is_empty()) {
        return Err(OrganizeError::EmptyName);
    }
    Ok(segments.join(FOLDER_SEP))
}

fn normalize_folder_field(path: impl Into<String>) -> Result<String, OrganizeError> {
    let path = path.into();
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    normalize_folder_path(trimmed)
}

pub(crate) fn is_same_or_descendant(path: &str, ancestor: &str) -> bool {
    if path == ancestor {
        return true;
    }
    if ancestor.is_empty() {
        return false;
    }
    path.strip_prefix(ancestor)
        .is_some_and(|rest| rest.starts_with(FOLDER_SEP))
}

fn remap_path(path: &str, old: &str, new: &str) -> String {
    if path == old {
        return new.to_owned();
    }
    if let Some(rest) = path
        .strip_prefix(old)
        .and_then(|r| r.strip_prefix(FOLDER_SEP))
    {
        if new.is_empty() {
            rest.to_owned()
        } else {
            format!("{new}{FOLDER_SEP}{rest}")
        }
    } else {
        path.to_owned()
    }
}

fn last_segment(path: &str) -> &str {
    path.rsplit(FOLDER_SEP).next().unwrap_or(path)
}

fn replace_last_segment(path: &str, name: &str) -> String {
    match path.rfind(FOLDER_SEP) {
        Some(pos) => format!("{}{FOLDER_SEP}{name}", &path[..pos]),
        None => name.to_owned(),
    }
}

fn next_duplicate_folder_path(collection: &Collection, old_path: &str) -> String {
    let base = format!("{old_path} (cópia)");
    if !folder_path_is_taken(collection, None, &base) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{old_path} (cópia {n})");
        if !folder_path_is_taken(collection, None, &candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Indica se um caminho que não está sendo movido, declarado ou citado por uma requisição,
/// é o novo caminho raiz ou descende dele.
fn folder_path_is_taken(collection: &Collection, moving: Option<&str>, new_path: &str) -> bool {
    let declared = collection.folders.iter().map(|f| f.path.as_str());
    let cited = collection.requests.iter().map(|r| r.folder.as_str());
    declared.chain(cited).any(|path| {
        !moving.is_some_and(|old| is_same_or_descendant(path, old))
            && is_same_or_descendant(path, new_path)
    })
}

fn merge_draft_value(original: &serde_json::Value, draft: &Draft) -> serde_json::Value {
    let mut obj = match original {
        serde_json::Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    obj.insert("id".into(), serde_json::Value::String(draft.id.clone()));
    match &draft.collection_id {
        Some(cid) => {
            obj.insert(
                "collection_id".into(),
                serde_json::Value::String(cid.clone()),
            );
        }
        None => {
            obj.remove("collection_id");
        }
    }
    obj.insert(
        "request".into(),
        serde_json::to_value(&draft.request).expect("request serializável"),
    );
    serde_json::Value::Object(obj)
}
