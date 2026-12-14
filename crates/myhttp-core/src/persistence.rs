use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::value::to_raw_value;
use tempfile::NamedTempFile;
use thiserror::Error;

use crate::workspace::{
    CURRENT_VERSION, Workspace, WorkspaceError, parse_workspace, serialize_workspace,
};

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

#[derive(Debug, Error)]
pub enum SaveError {
    #[error(transparent)]
    Migration(#[from] MigrationError),
    #[error("Falha de E/S ao salvar o workspace: {0}")]
    Io(#[from] io::Error),
    #[error("Não foi possível serializar o workspace.")]
    Encode,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveMode {
    Create,
    Replace,
}

impl Workspace {
    pub fn save(&self, path: &Path) -> Result<(), SaveError> {
        self.save_with(path, SaveMode::Replace)
    }

    /// Creates a new workspace without replacing a file, directory, or symbolic link.
    pub fn save_new(&self, path: &Path) -> Result<(), SaveError> {
        self.save_with(path, SaveMode::Create)
    }

    fn save_with(&self, path: &Path, mode: SaveMode) -> Result<(), SaveError> {
        let file_name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "workspace sem arquivo"))?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;

        let mut directory = parent.canonicalize()?;
        let mut target = directory.join(file_name);
        if mode == SaveMode::Replace {
            match fs::symlink_metadata(&target) {
                Ok(metadata) if metadata.file_type().is_symlink() => match target.canonicalize() {
                    Ok(resolved) => {
                        if !resolved.metadata()?.is_file() {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "workspace sem arquivo regular",
                            )
                            .into());
                        }
                        directory = resolved
                            .parent()
                            .ok_or_else(|| {
                                io::Error::new(
                                    io::ErrorKind::InvalidInput,
                                    "workspace sem diretório pai",
                                )
                            })?
                            .to_path_buf();
                        target = resolved;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                },
                Ok(metadata) => {
                    if !metadata.is_file() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "workspace sem arquivo regular",
                        )
                        .into());
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }

        let _lock = acquire_lock(&target)?;
        let mut temporary = NamedTempFile::new_in(&directory)?;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        serialize_workspace(temporary.as_file_mut(), self).map_err(|error| {
            match error.io_error_kind() {
                Some(kind) => SaveError::Io(io::Error::new(kind, error)),
                None => SaveError::Encode,
            }
        })?;
        temporary.write_all(b"\n")?;
        temporary.as_file().sync_all()?;

        let directory_handle = File::open(&directory)?;
        if mode == SaveMode::Replace
            && let Some(original) = existing_legacy_workspace(&target)?
        {
            let backup = adjacent_path(&target, ".v1.bak");
            ensure_backup(&backup, &directory, &original)?;
            directory_handle.sync_all()?;
            if fs::read(&target)? != original {
                return Err(MigrationError::SourceChanged.into());
            }
        }
        match mode {
            SaveMode::Create => temporary.persist_noclobber(&target),
            SaveMode::Replace => temporary.persist(&target),
        }
        .map_err(|error| error.error)?;
        directory_handle.sync_all()?;
        Ok(())
    }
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
    let _lock = acquire_lock(&path)?;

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

fn existing_legacy_workspace(path: &Path) -> Result<Option<Vec<u8>>, SaveError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(metadata) if metadata.file_type().is_symlink() => {
            // Preserve the behavior for a dangling link. A link created since the
            // target was resolved must not redirect the read to another file.
            if path.try_exists()? {
                return Err(MigrationError::SourceChanged.into());
            }
            return Ok(None);
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workspace sem arquivo regular",
            )
            .into());
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let original = fs::read(path)?;
    let (_, version, _) = parse_workspace(&original).map_err(MigrationError::from)?;
    Ok((version != CURRENT_VERSION).then_some(original))
}

fn acquire_lock(path: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(adjacent_path(path, ".lock"))?;
    lock.lock()?;
    Ok(lock)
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
