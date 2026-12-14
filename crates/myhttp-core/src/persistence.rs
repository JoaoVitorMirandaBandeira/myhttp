use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::value::to_raw_value;
use tempfile::NamedTempFile;
use thiserror::Error;

use crate::workspace::{CURRENT_VERSION, Workspace, WorkspaceError, parse_workspace};

#[derive(Debug, PartialEq, Eq)]
pub enum Migration {
    Migrated { backup: PathBuf },
    AlreadyCurrent,
}

#[derive(Debug, Error)]
pub enum MigrationError {
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    #[error("Falha de E/S durante a migração do workspace: {0}")]
    Io(#[from] io::Error),
    #[error("Não foi possível serializar o workspace migrado.")]
    Encode,
    #[error("O backup existente difere do workspace original ou não é um arquivo privado.")]
    BackupConflict,
    #[error("O workspace mudou durante a migração. Feche o aplicativo antes de tentar novamente.")]
    SourceChanged,
}

pub fn migrate_workspace(path: &Path) -> Result<Migration, MigrationError> {
    let path = path.canonicalize()?;
    if !path.metadata()?.is_file() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "workspace sem arquivo regular").into(),
        );
    }
    let directory = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "workspace sem diretório pai")
    })?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(adjacent_path(&path, ".lock"))?;
    lock.lock()?;

    let original = fs::read(&path)?;
    let (_, version, mut document) = parse_workspace(&original)?;
    if version == CURRENT_VERSION {
        return Ok(Migration::AlreadyCurrent);
    }

    let version = to_raw_value(&CURRENT_VERSION).map_err(|_| MigrationError::Encode)?;
    document.insert("version".into(), &version);
    let mut migrated = NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(migrated.as_file_mut(), &document).map_err(|error| match error
        .io_error_kind()
    {
        Some(kind) => MigrationError::Io(io::Error::new(kind, error)),
        None => MigrationError::Encode,
    })?;
    migrated.write_all(b"\n")?;
    migrated.as_file().sync_all()?;

    let backup = adjacent_path(&path, ".v1.bak");
    ensure_backup(&backup, directory, &original)?;
    let directory_handle = File::open(directory)?;
    directory_handle.sync_all()?;

    if fs::read(&path)? != original {
        return Err(MigrationError::SourceChanged);
    }
    migrated.persist(&path).map_err(|error| error.error)?;
    directory_handle.sync_all()?;
    Ok(Migration::Migrated { backup })
}

impl Workspace {
    /// Writes a new workspace without replacing an existing file.
    pub fn save_new(&self, path: &Path) -> io::Result<()> {
        #[derive(Serialize)]
        struct VersionedWorkspace<'a> {
            version: u64,
            #[serde(flatten)]
            workspace: &'a Workspace,
        }

        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut temporary = NamedTempFile::new_in(directory)?;
        let document = VersionedWorkspace {
            version: CURRENT_VERSION,
            workspace: self,
        };
        serde_json::to_writer_pretty(temporary.as_file_mut(), &document)?;
        temporary.write_all(b"\n")?;
        temporary.as_file().sync_all()?;
        temporary
            .persist_noclobber(path)
            .map_err(|error| error.error)?;
        File::open(directory)?.sync_all()
    }
}

fn adjacent_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    name.into()
}

fn ensure_backup(path: &Path, directory: &Path, original: &[u8]) -> Result<(), MigrationError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file()
                || metadata.permissions().mode() & 0o077 != 0
                || fs::read(path)? != original
            {
                return Err(MigrationError::BackupConflict);
            }
            File::open(path)?.sync_all()?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut backup = NamedTempFile::new_in(directory)?;
            backup.write_all(original)?;
            backup.as_file().sync_all()?;
            backup
                .persist_noclobber(path)
                .map_err(|error| error.error)?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
