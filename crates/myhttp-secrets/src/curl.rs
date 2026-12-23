//! Cópia de uma requisição já preparada como comando cURL para shell POSIX. Os valores vão
//! como serão enviados; o comando contém credenciais e não deve ser registrado em log.

use std::fmt::{self, Write as _};

use myhttp_core::{
    DEFAULT_MIME, PreparedField, PreparedRequest, PreparedUpload, is_header_name, is_valid_mime,
};
use thiserror::Error;

#[derive(Clone, PartialEq, Eq)]
pub struct CurlCopy {
    pub command: String,
}

impl fmt::Debug for CurlCopy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // O comando contém as credenciais reais.
        formatter.debug_struct("CurlCopy").finish_non_exhaustive()
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CurlCopyError {
    #[error("Use uma URL HTTP ou HTTPS válida para copiar como cURL.")]
    Url,
    #[error("Método HTTP inválido.")]
    Method,
    #[error("Selecione Nenhum no corpo para copiar uma requisição HEAD.")]
    HeadBody,
    #[error("Há um cabeçalho que não pode ser copiado no comando.")]
    Header,
    #[error("A requisição contém um caractere nulo, que não cabe em um comando.")]
    Nul,
    #[error("O corpo da requisição não está em texto UTF-8.")]
    Body,
    #[error("Não é possível copiar o corpo Arquivo como cURL.")]
    File,
    #[error("O nome de um campo Multipart não pode ficar vazio nem conter `=` no cURL.")]
    FieldName,
    #[error("O caminho do arquivo Multipart deve estar em UTF-8 e não pode ser vazio nem `-`.")]
    Path,
    #[error("O nome de arquivo informado no Multipart não pode ficar vazio.")]
    FileName,
    #[error(
        "O tipo de um arquivo Multipart é inválido ou contém uma vírgula ou um modificador do cURL."
    )]
    Mime,
    #[error("Um campo Multipart contém um caractere de controle incompatível com o shell.")]
    Control,
}

/// Gera o comando a partir da requisição preparada, com variáveis e segredos resolvidos.
pub fn copy_as_curl(
    request: &PreparedRequest,
    upload: Option<&PreparedUpload>,
) -> Result<CurlCopy, CurlCopyError> {
    let method = request.method.as_str().to_ascii_uppercase();
    if method.contains('{') || !is_header_name(&method) {
        return Err(CurlCopyError::Method);
    }
    if method == "HEAD" && (request.body.is_some() || upload.is_some()) {
        return Err(CurlCopyError::HeadBody);
    }
    let fields = match upload {
        Some(PreparedUpload::Multipart(fields)) => fields.as_slice(),
        Some(PreparedUpload::File(_)) => return Err(CurlCopyError::File),
        None => &[],
    };
    let url = request.url.to_string();
    check_url(&url)?;

    let mut arguments: Vec<(&str, String)> = vec![("--url", url.clone())];
    let default_method = if request.body.is_some() || !fields.is_empty() {
        "POST"
    } else {
        "GET"
    };
    if method == "HEAD" {
        arguments.push(("-I", String::new()));
    } else if method != default_method {
        arguments.push(("-X", method));
    }

    for (name, value) in &request.headers {
        // Assim como o transporte, o cURL calcula o tamanho e o delimitador do Multipart.
        if upload.is_some()
            && matches!(
                name.as_str(),
                "content-type" | "content-length" | "transfer-encoding"
            )
        {
            continue;
        }
        let value = std::str::from_utf8(value.as_bytes()).map_err(|_| CurlCopyError::Header)?;
        if value.contains(['\0', '\r', '\n']) {
            return Err(CurlCopyError::Header);
        }
        let header = if value.is_empty() {
            // `Nome:` removeria o cabeçalho; `Nome;` o envia vazio.
            format!("{};", name.as_str())
        } else {
            format!("{}: {value}", name.as_str())
        };
        arguments.push(("-H", header));
    }

    if let Some(body) = &request.body {
        if body.contains(&0) {
            return Err(CurlCopyError::Nul);
        }
        let body = std::str::from_utf8(body).map_err(|_| CurlCopyError::Body)?;
        arguments.push(("--data-raw", body.to_owned()));
    }
    for field in fields {
        let (PreparedField::Text { name, .. } | PreparedField::File { name, .. }) = field;
        if name.trim().is_empty() || name.contains('=') {
            return Err(CurlCopyError::FieldName);
        }
        match field {
            PreparedField::Text { name, value } => {
                arguments.push(("--form-string", format!("{name}={value}")));
            }
            PreparedField::File {
                name,
                path,
                file_name,
                content_type,
            } => {
                let path = path
                    .to_str()
                    .filter(|p| !matches!(*p, "" | "-"))
                    .ok_or(CurlCopyError::Path)?;
                let mut part = format!("{name}=@{}", form_quote(path));
                if let Some(file_name) = file_name {
                    if file_name.is_empty() {
                        return Err(CurlCopyError::FileName);
                    }
                    let _ = write!(part, ";filename={}", form_quote(file_name));
                }
                let mime = form_mime(content_type.as_deref().unwrap_or(DEFAULT_MIME))?;
                let _ = write!(part, ";type={mime}");
                arguments.push(("-F", part));
            }
        }
    }

    let mut command = String::from("curl");
    if url.contains(['[', ']', '{', '}']) {
        // Sem isto, o cURL expandiria chaves e colchetes da URL.
        command.push_str(" --globoff");
    }
    for (flag, value) in arguments {
        if flag == "-I" {
            command.push_str(" \\\n  -I");
            continue;
        }
        if value.contains('\0') {
            return Err(CurlCopyError::Nul);
        }
        // Alguns shells interpretam as aspas de $'...' como aspas simples comuns.
        if matches!(flag, "-F" | "--form-string") && needs_ansi_c(&value) {
            return Err(CurlCopyError::Control);
        }
        let _ = write!(command, " \\\n  {flag} {}", quote(&value));
    }

    Ok(CurlCopy { command })
}

/// Em `-F`, uma vírgula abre outro arquivo e alguns parâmetros viram instruções.
fn form_mime(mime: &str) -> Result<&str, CurlCopyError> {
    if mime.contains('\0') {
        return Err(CurlCopyError::Nul);
    }
    if !is_valid_mime(mime) || mime.contains(',') {
        return Err(CurlCopyError::Mime);
    }
    for param in mime.split(';').skip(1) {
        if let Some((key, _)) = param.trim_start().split_once('=')
            && matches!(
                key.to_ascii_lowercase().as_str(),
                "type" | "filename" | "headers" | "encoder"
            )
        {
            return Err(CurlCopyError::Mime);
        }
    }
    Ok(mime)
}

/// Aspas da sintaxe de `-F`, antes das aspas do shell.
fn form_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', r"\\").replace('"', r#"\""#))
}

/// Recusa o que faria o cURL ler um arquivo ou usar outro protocolo.
fn check_url(url: &str) -> Result<(), CurlCopyError> {
    let valid_scheme = url.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    });
    if !valid_scheme || url.chars().any(|ch| ch.is_control() || ch == ' ') {
        return Err(CurlCopyError::Url);
    }
    Ok(())
}

fn needs_ansi_c(value: &str) -> bool {
    value
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
}

/// Aspas simples não permitem nenhuma expansão. Caracteres de controle usam `$'...'`,
/// porque o terminal poderia interpretá-los durante a colagem.
fn quote(value: &str) -> String {
    if !needs_ansi_c(value) {
        return format!("'{}'", value.replace('\'', r"'\''"));
    }
    let mut output = String::from("$'");
    for ch in value.chars() {
        match ch {
            '\\' => output.push_str(r"\\"),
            '\'' => output.push_str(r"\'"),
            '\n' => output.push_str(r"\n"),
            '\t' => output.push_str(r"\t"),
            ch if ch.is_control() => {
                for byte in ch.encode_utf8(&mut [0; 4]).bytes() {
                    let _ = write!(output, "\\{byte:03o}");
                }
            }
            ch => output.push(ch),
        }
    }
    output.push('\'');
    output
}
