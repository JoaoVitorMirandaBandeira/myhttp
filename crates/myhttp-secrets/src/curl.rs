//! Cópia de uma requisição já preparada como comando cURL para shell POSIX. Os valores vão
//! como serão enviados; o comando contém credenciais e não deve ser registrado em log.

use std::fmt::{self, Write as _};

use myhttp_core::{PreparedRequest, is_header_name};
use thiserror::Error;

#[derive(Clone, PartialEq, Eq)]
pub struct CurlCopy {
    pub command: String,
    /// Trechos que não puderam entrar no comando, sem os valores.
    pub notes: Vec<String>,
}

impl fmt::Debug for CurlCopy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // O comando contém as credenciais reais.
        formatter
            .debug_struct("CurlCopy")
            .field("notes", &self.notes)
            .finish_non_exhaustive()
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
    #[error("Informe um nome válido para a API key.")]
    ApiKey,
    #[error("A requisição contém um caractere nulo, que não cabe em um comando.")]
    Nul,
    #[error("O corpo da requisição não está em texto UTF-8.")]
    Body,
}

/// Gera o comando a partir da requisição preparada, com variáveis e segredos resolvidos.
pub fn copy_as_curl(request: &PreparedRequest) -> Result<CurlCopy, CurlCopyError> {
    let method = request.method.as_str().to_ascii_uppercase();
    if method.contains('{') || !is_header_name(&method) {
        return Err(CurlCopyError::Method);
    }
    if method == "HEAD" && request.body.is_some() {
        return Err(CurlCopyError::HeadBody);
    }
    let url = request.url.to_string();
    check_url(&url)?;

    let mut arguments: Vec<(&str, String)> = vec![("--url", url.clone())];
    if method == "HEAD" {
        arguments.push(("-I", String::new()));
    } else if method
        != if request.body.is_some() {
            "POST"
        } else {
            "GET"
        }
    {
        arguments.push(("-X", method));
    }

    for (name, value) in &request.headers {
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
        let _ = write!(command, " \\\n  {flag} {}", quote(&value));
    }

    Ok(CurlCopy {
        command,
        notes: Vec::new(),
    })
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

/// Aspas simples não permitem nenhuma expansão. Caracteres de controle usam `$'...'`,
/// porque o terminal poderia interpretá-los durante a colagem.
fn quote(value: &str) -> String {
    if !value
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
    {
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
