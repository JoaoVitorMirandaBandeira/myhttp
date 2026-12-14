use std::fmt;
use std::time::Duration;

use serde::Serialize;
use url::Url;

/// Versão do protocolo HTTP negociada na resposta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HttpVersion {
    Http10,
    Http11,
    Http2,
    Other,
}

impl HttpVersion {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http10 => "HTTP/1.0",
            Self::Http11 => "HTTP/1.1",
            Self::Http2 => "HTTP/2",
            Self::Other => "HTTP",
        }
    }
}

impl fmt::Display for HttpVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl From<http::Version> for HttpVersion {
    fn from(version: http::Version) -> Self {
        match version {
            http::Version::HTTP_10 => Self::Http10,
            http::Version::HTTP_11 => Self::Http11,
            http::Version::HTTP_2 => Self::Http2,
            _ => Self::Other,
        }
    }
}

/// Registro de um salto de redirecionamento seguido pelo cliente.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RedirectHop {
    pub status: u16,
    pub location: String,
    pub target_url: String,
}

/// Tempos medidos durante a troca HTTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseTiming {
    pub ttfb: Duration,
    pub total: Duration,
}

/// Resultado estruturado de uma resposta HTTP para UI e CLI.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: Option<String>,
    pub version: HttpVersion,
    pub final_url: Url,
    pub redirects: Vec<RedirectHop>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub content_type: Option<String>,
    pub timing: ResponseTiming,
}

/// Prévia textual ou binária de um corpo de resposta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponsePreview {
    pub text: Option<String>,
    pub pretty_json: Option<String>,
    pub clipped: bool,
    pub is_binary: bool,
}

impl HttpResponse {
    /// Verifica se há pelo menos um cabeçalho com o nome informado (sem diferenciar maiúsculas).
    pub fn has_header(&self, name: &str) -> bool {
        self.headers
            .iter()
            .any(|(header, _)| header.eq_ignore_ascii_case(name))
    }

    /// Retorna todos os valores de um cabeçalho na ordem recebida (preservando cabeçalhos repetidos).
    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// Retorna os desafios `WWW-Authenticate` presentes na resposta.
    pub fn www_authenticate(&self) -> Vec<&str> {
        self.header_values("www-authenticate")
    }

    /// Indica se a resposta representa um desafio de autenticação HTTP (401 ou 403).
    pub fn is_auth_challenge(&self) -> bool {
        matches!(self.status, 401 | 403)
    }

    /// Gera uma prévia segura do corpo até `max_bytes`, espelhando as regras do protótipo Python.
    pub fn preview(&self, max_bytes: usize) -> ResponsePreview {
        let clipped = self.body.len() > max_bytes;
        let slice = &self.body[..self.body.len().min(max_bytes)];

        let decoded = match std::str::from_utf8(slice) {
            Ok(text) => text,
            Err(error) => {
                // Ao truncar uma prévia no meio de um caractere UTF-8 multibyte, preserva o prefixo válido.
                if clipped && error.error_len().is_none() {
                    std::str::from_utf8(&slice[..error.valid_up_to()]).unwrap_or("")
                } else {
                    return ResponsePreview {
                        text: None,
                        pretty_json: None,
                        clipped,
                        is_binary: true,
                    };
                }
            }
        };

        let text = decoded.strip_prefix('\u{feff}').unwrap_or(decoded);
        if text
            .chars()
            .any(|ch| (ch as u32) < 32 && !matches!(ch, '\n' | '\r' | '\t' | '\x0c'))
        {
            return ResponsePreview {
                text: None,
                pretty_json: None,
                clipped,
                is_binary: true,
            };
        }

        let media_type = self
            .content_type
            .as_deref()
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let trimmed = text.trim_start();
        let looks_json =
            media_type.contains("json") || trimmed.starts_with('{') || trimmed.starts_with('[');

        let pretty_json = if !clipped && looks_json {
            serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .and_then(|value| serde_json::to_string_pretty(&value).ok())
        } else {
            None
        };

        ResponsePreview {
            text: Some(text.to_string()),
            pretty_json,
            clipped,
            is_binary: false,
        }
    }
}
