//! Leitura e gravação atômica do arquivo, com as garantias de `persistence.rs` do núcleo.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::body::{self, BodyState, MAX_TOTAL_BYTES};
use crate::{Entry, HistoryError, Retention};

const VERSION: u64 = 1;

#[derive(Serialize, Deserialize)]
pub(crate) struct Store {
    version: u64,
    /// Nunca volta atrás: um ID antigo não pode apontar para uma entrada nova.
    next_id: u64,
    pub(crate) retention: Retention,
    /// Guardar o corpo das respostas. Desligado não apaga o que já foi guardado. Ausente em
    /// arquivos anteriores, que ficam desligados.
    #[serde(default)]
    pub(crate) keep_responses: bool,
    pub(crate) entries: Vec<Entry>,
}

impl Store {
    pub(crate) fn next_id(&self) -> u64 {
        self.next_id
    }

    pub(crate) fn push(&mut self, mut entry: Entry) -> u64 {
        let id = self.next_id;
        self.next_id = id.saturating_add(1);
        entry.id = id;
        self.entries.push(entry);
        id
    }

    pub(crate) fn prune(&mut self, now_ms: u64) {
        let max_age = self.retention.max_age.as_millis();
        let recorded = |entry: &Entry| entry.recorded_at_ms.unwrap_or(entry.at_ms);
        self.entries
            .retain(|entry| u128::from(now_ms.saturating_sub(recorded(entry))) <= max_age);
        self.entries
            .sort_by_key(|entry| (recorded(entry), entry.id));
        let excess = self
            .entries
            .len()
            .saturating_sub(self.retention.max_entries);
        self.entries.drain(..excess);
        self.evict_bodies();
    }

    /// Tira os corpos mais antigos até a soma caber em `MAX_TOTAL_BYTES`. As entradas ficam, e a
    /// varredura de `update` apaga os arquivos.
    fn evict_bodies(&mut self) {
        let saved = |entry: &Entry| match entry.body {
            Some(BodyState::Saved { bytes }) => Some(bytes),
            _ => None,
        };
        let mut total: u64 = self.entries.iter().filter_map(saved).sum();
        // Em ordem do mais antigo para o mais novo.
        for entry in &mut self.entries {
            if total <= MAX_TOTAL_BYTES {
                break;
            }
            if let Some(bytes) = saved(entry) {
                total -= bytes;
                entry.body = Some(BodyState::Evicted);
            }
        }
    }
}

/// Um arquivo ausente é um histórico vazio.
pub(crate) fn load(path: &Path) -> Result<Store, HistoryError> {
    #[derive(Deserialize)]
    struct Header {
        version: u64,
    }

    match fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "histórico sem arquivo regular",
            )
            .into());
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Store {
                version: VERSION,
                next_id: 1,
                retention: Retention::default(),
                keep_responses: false,
                entries: Vec::new(),
            });
        }
        Err(error) => return Err(error.into()),
    }
    let bytes = fs::read(path)?;
    // O texto do erro do serde fica de fora, pois pode citar o conteúdo do arquivo.
    let corrupted = |_| HistoryError::Corrupted(path.to_path_buf());
    let header: Header = serde_json::from_slice(&bytes).map_err(corrupted)?;
    if header.version != VERSION {
        return Err(HistoryError::Version(header.version));
    }
    serde_json::from_slice(&bytes).map_err(corrupted)
}

/// Lê, altera e grava sob o mesmo bloqueio, para que gravações simultâneas não se percam. `change`
/// recebe a pasta dos corpos, que só deve ser escrita por ele. Depois de gravar o arquivo, apaga o
/// que nenhuma entrada guardada referencia.
pub(crate) fn update<T>(
    path: &Path,
    change: impl FnOnce(&mut Store, &Path) -> T,
) -> Result<T, HistoryError> {
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "histórico sem arquivo"))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;

    // Um link simbólico continua sendo um link: o arquivo apontado é que muda.
    let target = match path.canonicalize() {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            parent.canonicalize()?.join(file_name)
        }
        Err(error) => return Err(error.into()),
    };
    let directory = target.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "histórico sem diretório pai")
    })?;

    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(lock_path(&target))?;
    lock.lock()?;

    let bodies = body::dir_of(&target);
    let mut store = load(&target)?;
    let result = change(&mut store, &bodies);

    let mut temporary = NamedTempFile::new_in(directory)?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer(temporary.as_file_mut(), &store).map_err(|error| {
        match error.io_error_kind() {
            Some(kind) => HistoryError::Io(io::Error::new(kind, error)),
            None => HistoryError::Encode,
        }
    })?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(&target).map_err(|error| error.error)?;
    File::open(directory)?.sync_all()?;
    // Depois de gravado: um corpo só some quando nenhuma entrada gravada o aponta mais.
    let keep: HashSet<u64> = store
        .entries
        .iter()
        .filter(|entry| matches!(entry.body, Some(BodyState::Saved { .. })))
        .map(|entry| entry.id)
        .collect();
    body::sweep(&bodies, &keep)?;
    Ok(result)
}

fn lock_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(".lock");
    name.into()
}
