//! Conversão, validação e prévia de uploads (`Arquivo` e `Multipart`) sem leitura do conteúdo em disco.

use std::{
    collections::{HashMap, HashSet},
    fmt, fs, io,
    path::{Path, PathBuf},
};

use myhttp_core::{PreparedField, PreparedUpload, Request, Upload, UploadField};
use regex::Captures;

use super::{
    Form,
    preview::{MASK, REFERENCE, sensitive_header},
};
use crate::{body::BodyKind, demo::SendError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultipartKind {
    Text,
    File,
}

/// Linha editável de um formulário `multipart/form-data`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultipartRow {
    pub kind: MultipartKind,
    pub name: String,
    pub value: String,
    pub path: String,
    pub file_name: String,
    pub content_type: String,
}

impl MultipartRow {
    pub fn text(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            kind: MultipartKind::Text,
            name: name.into(),
            value: value.into(),
            path: String::new(),
            file_name: String::new(),
            content_type: String::new(),
        }
    }

    pub fn file(
        name: impl Into<String>,
        path: impl Into<String>,
        file_name: impl Into<String>,
        content_type: impl Into<String>,
    ) -> Self {
        Self {
            kind: MultipartKind::File,
            name: name.into(),
            value: String::new(),
            path: path.into(),
            file_name: file_name.into(),
            content_type: content_type.into(),
        }
    }

    pub fn is_blank(&self) -> bool {
        match self.kind {
            MultipartKind::Text => self.name.is_empty() && self.value.is_empty(),
            MultipartKind::File => {
                self.name.is_empty()
                    && self.path.is_empty()
                    && self.file_name.is_empty()
                    && self.content_type.is_empty()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadPathIssue {
    Empty,
    UndefinedVariable(String),
    NotFound(PathBuf),
    PermissionDenied(PathBuf),
    NotRegularFile(PathBuf),
    Unreadable(PathBuf),
}

impl fmt::Display for UploadPathIssue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("Nenhum arquivo selecionado."),
            Self::UndefinedVariable(name) => {
                write!(formatter, "Variável não definida no caminho: {name}.")
            }
            Self::NotFound(path) => write!(formatter, "Caminho ausente: {}", path.display()),
            Self::PermissionDenied(path) => {
                write!(
                    formatter,
                    "Sem permissão para ler o arquivo: {}",
                    path.display()
                )
            }
            Self::NotRegularFile(path) => {
                write!(
                    formatter,
                    "O caminho não é um arquivo regular: {}",
                    path.display()
                )
            }
            Self::Unreadable(path) => {
                write!(
                    formatter,
                    "Não foi possível acessar o arquivo: {}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for UploadPathIssue {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathStatus {
    pub resolved: String,
    pub size: Option<u64>,
    pub issue: Option<UploadPathIssue>,
}

/// Resumo do upload para a aba Prévia, sem ler o conteúdo dos arquivos no disco.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadPreview {
    File {
        path: String,
        size: Option<u64>,
        issue: Option<UploadPathIssue>,
    },
    Multipart(Vec<UploadPreviewField>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadPreviewField {
    Text {
        name: String,
        value: String,
        sensitive: bool,
    },
    File {
        name: String,
        path: String,
        file_name: Option<String>,
        content_type: Option<String>,
        size: Option<u64>,
        issue: Option<UploadPathIssue>,
    },
}

/// Substitui referências `{{variável}}` pelo mapa informado e devolve a primeira ausente.
pub fn resolve_template<'a>(
    text: &str,
    lookup: impl Fn(&str) -> Option<&'a str>,
) -> (String, Option<String>) {
    let mut missing = None;
    let resolved = REFERENCE.replace_all(text, |capture: &Captures<'_>| {
        let key = capture[1].trim();
        match lookup(key) {
            Some(value) => value.to_owned(),
            None => {
                if missing.is_none() {
                    missing = Some(key.to_owned());
                }
                capture[0].to_owned()
            }
        }
    });
    (resolved.into_owned(), missing)
}

fn check_regular_file(path: &Path) -> Result<u64, UploadPathIssue> {
    if path.as_os_str().is_empty() {
        return Err(UploadPathIssue::Empty);
    }
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(metadata.len()),
        Ok(_) => Err(UploadPathIssue::NotRegularFile(path.to_path_buf())),
        Err(error) => Err(match error.kind() {
            io::ErrorKind::NotFound => UploadPathIssue::NotFound(path.to_path_buf()),
            io::ErrorKind::PermissionDenied => {
                UploadPathIssue::PermissionDenied(path.to_path_buf())
            }
            _ => UploadPathIssue::Unreadable(path.to_path_buf()),
        }),
    }
}

/// Inspeciona apenas metadados do caminho após resolver variáveis, sem abrir ou ler conteúdo.
pub fn inspect_path<'a>(raw: &str, lookup: impl Fn(&str) -> Option<&'a str>) -> PathStatus {
    let (resolved, missing_var) = resolve_template(raw, lookup);
    if resolved.trim().is_empty() {
        return PathStatus {
            resolved,
            size: None,
            issue: Some(UploadPathIssue::Empty),
        };
    }
    if let Some(name) = missing_var {
        return PathStatus {
            resolved,
            size: None,
            issue: Some(UploadPathIssue::UndefinedVariable(name)),
        };
    }
    match check_regular_file(Path::new(&resolved)) {
        Ok(size) => PathStatus {
            resolved,
            size: Some(size),
            issue: None,
        },
        Err(issue) => PathStatus {
            resolved,
            size: None,
            issue: Some(issue),
        },
    }
}

pub fn read_upload(request: &Request) -> (BodyKind, String, Vec<MultipartRow>) {
    match request.upload.as_ref() {
        Some(Upload::File { path }) => (BodyKind::Binary, path.clone(), Vec::new()),
        Some(Upload::Multipart { fields }) => (
            BodyKind::FormData,
            String::new(),
            fields.iter().map(row_from_field).collect(),
        ),
        None => (BodyKind::None, String::new(), Vec::new()),
    }
}

fn row_from_field(field: &UploadField) -> MultipartRow {
    match field {
        UploadField::Text { name, value } => MultipartRow::text(name, value),
        UploadField::File {
            name,
            path,
            file_name,
            content_type,
        } => MultipartRow::file(
            name,
            path,
            file_name.as_deref().unwrap_or_default(),
            content_type.as_deref().unwrap_or_default(),
        ),
    }
}

fn optional_text(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.to_owned())
}

pub fn write_upload(form: &Form) -> Result<Option<Upload>, String> {
    match form.body_kind {
        BodyKind::Binary => Ok(Some(Upload::File {
            path: form.file_path.clone(),
        })),
        BodyKind::FormData => {
            let mut fields = Vec::new();
            for row in form.multipart.iter().filter(|row| !row.is_blank()) {
                if row.name.trim().is_empty() {
                    return Err(
                        "Há um campo sem nome em multipart. Preencha o nome ou remova a linha."
                            .to_owned(),
                    );
                }
                fields.push(match row.kind {
                    MultipartKind::Text => UploadField::Text {
                        name: row.name.clone(),
                        value: row.value.clone(),
                    },
                    MultipartKind::File => UploadField::File {
                        name: row.name.clone(),
                        path: row.path.clone(),
                        file_name: optional_text(&row.file_name),
                        content_type: optional_text(&row.content_type),
                    },
                });
            }
            Ok(Some(Upload::Multipart { fields }))
        }
        BodyKind::None | BodyKind::Raw | BodyKind::UrlEncoded | BodyKind::GraphQl => Ok(None),
    }
}

pub fn validate_prepared_upload(upload: &PreparedUpload) -> Result<(), SendError> {
    match upload {
        PreparedUpload::File(path) => {
            if path.as_os_str().is_empty() {
                return Err(SendError {
                    title: "Caminho ausente",
                    detail: "Selecione um arquivo para enviar no corpo da requisição.".to_owned(),
                });
            }
            check_regular_file(path)
                .map(|_| ())
                .map_err(|issue| SendError {
                    title: "Caminho ausente",
                    detail: issue.to_string(),
                })
        }
        PreparedUpload::Multipart(fields) => {
            for (index, field) in fields.iter().enumerate() {
                if let PreparedField::File { name, path, .. } = field {
                    if path.as_os_str().is_empty() {
                        return Err(SendError {
                            title: "Caminho ausente",
                            detail: format!(
                                "Selecione um arquivo para o campo \"{name}\" (linha {}).",
                                index + 1
                            ),
                        });
                    }
                    if let Err(issue) = check_regular_file(path) {
                        return Err(SendError {
                            title: "Caminho ausente",
                            detail: format!("Campo \"{name}\" (linha {}): {issue}", index + 1),
                        });
                    }
                }
            }
            Ok(())
        }
    }
}

pub fn build_upload_preview(
    upload: &Upload,
    values: &HashMap<String, String>,
    masked_values: &HashMap<String, String>,
    sensitive_vars: &HashSet<String>,
) -> UploadPreview {
    let lookup = |name: &str| values.get(name).map(String::as_str);
    let masked_lookup = |name: &str| masked_values.get(name).map(String::as_str);
    match upload {
        Upload::File { path } => {
            let status = inspect_path(path, lookup);
            UploadPreview::File {
                path: status.resolved,
                size: status.size,
                issue: status.issue,
            }
        }
        Upload::Multipart { fields } => UploadPreview::Multipart(
            fields
                .iter()
                .map(|field| match field {
                    UploadField::Text { name, value } => {
                        let resolved_name = resolve_template(name, lookup).0;
                        let sensitive = sensitive_header(&resolved_name, lookup)
                            || REFERENCE.captures_iter(value).any(|capture| {
                                capture
                                    .get(1)
                                    .is_some_and(|var| sensitive_vars.contains(var.as_str().trim()))
                            });
                        let resolved_value = if sensitive_header(&resolved_name, lookup) {
                            MASK.to_owned()
                        } else {
                            resolve_template(value, masked_lookup).0
                        };
                        UploadPreviewField::Text {
                            name: resolved_name,
                            value: resolved_value,
                            sensitive,
                        }
                    }
                    UploadField::File {
                        name,
                        path,
                        file_name,
                        content_type,
                    } => {
                        let status = inspect_path(path, lookup);
                        let resolved_name = resolve_template(name, lookup).0;
                        let resolved_file_name = file_name
                            .as_deref()
                            .map(|text| resolve_template(text, lookup).0);
                        let resolved_content_type = content_type
                            .as_deref()
                            .map(|text| resolve_template(text, lookup).0);
                        UploadPreviewField::File {
                            name: resolved_name,
                            path: status.resolved,
                            file_name: resolved_file_name,
                            content_type: resolved_content_type,
                            size: status.size,
                            issue: status.issue,
                        }
                    }
                })
                .collect(),
        ),
    }
}
