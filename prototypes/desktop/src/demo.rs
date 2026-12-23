use std::time::Duration;

use myhttp_transport::{DEFAULT_PREVIEW_BYTES, HttpResponse, RedirectHop};

use crate::response_model::formatted_view;

pub const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

pub struct Example {
    pub group: &'static str,
    pub name: &'static str,
    pub method: &'static str,
    pub url: &'static str,
    pub headers: &'static str,
    pub body: &'static str,
}

pub const EXAMPLES: [Example; 5] = [
    Example {
        group: "Contas",
        name: "Consultar conta",
        method: "GET",
        url: "{{baseUrl}}/contas/42?expand=limites",
        headers: "Accept: application/json",
        body: "",
    },
    Example {
        group: "Contas",
        name: "Criar conta",
        method: "POST",
        url: "{{baseUrl}}/contas",
        headers: "Accept: application/json\nContent-Type: application/json",
        body: "{\n    \"titular\": \"Ana Souza\",\n    \"plano\": \"basico\"\n}",
    },
    Example {
        group: "Usuários",
        name: "Listar usuários",
        method: "GET",
        url: "{{baseUrl}}/usuarios?pagina=1&limite=20",
        headers: "Accept: application/json",
        body: "",
    },
    Example {
        group: "Usuários",
        name: "Atualizar usuário",
        method: "PUT",
        url: "{{baseUrl}}/usuarios/7",
        headers: "Accept: application/json",
        body: "{\n    \"nome\": \"Bruno Lima\"\n}",
    },
    Example {
        group: "Usuários",
        name: "Remover usuário",
        method: "DELETE",
        url: "{{baseUrl}}/usuarios/7",
        headers: "Accept: application/json",
        body: "",
    },
];

pub struct Exchange {
    pub status: u16,
    pub status_text: String,
    pub duration_ms: u128,
    pub http_version: &'static str,
    pub original: String,
    pub formatted: String,
    pub headers: Vec<(String, String)>,
    pub bytes: Vec<u8>,
    pub is_binary: bool,
    pub is_json: bool,
    pub clipped: bool,
    pub transport: Transport,
}

pub struct Transport {
    pub ttfb: Duration,
    pub final_url: url::Url,
    pub redirects: Vec<RedirectHop>,
}

pub struct SendError {
    pub title: &'static str,
    pub detail: String,
}

impl Exchange {
    pub fn from_http(response: HttpResponse) -> Self {
        let preview = response.preview(DEFAULT_PREVIEW_BYTES);
        let original = preview.text.unwrap_or_default();
        let is_json = preview.pretty_json.is_some();
        // O Formatado sai do texto original, não do `to_string_pretty`: este perderia os números.
        let (formatted, format_clipped) = if is_json {
            formatted_view(&original)
        } else {
            (original.clone(), false)
        };
        let status_text = response
            .reason
            .filter(|text| !text.is_empty())
            .or_else(|| {
                http::StatusCode::from_u16(response.status)
                    .ok()
                    .and_then(|status| status.canonical_reason())
                    .map(str::to_owned)
            })
            .map_or_else(
                || response.status.to_string(),
                |reason| format!("{} {reason}", response.status),
            );
        Self {
            status: response.status,
            status_text,
            duration_ms: response.timing.total.as_millis(),
            http_version: response.version.as_str(),
            original,
            formatted,
            headers: response.headers,
            bytes: response.body,
            is_binary: preview.is_binary,
            is_json,
            clipped: preview.clipped || format_clipped,
            transport: Transport {
                ttfb: response.timing.ttfb,
                final_url: response.final_url,
                redirects: response.redirects,
            },
        }
    }

    /// O corpo inteiro, como foi recebido.
    pub fn body(&self) -> &[u8] {
        &self.bytes
    }

    pub fn body_len(&self) -> usize {
        self.body().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myhttp_transport::{HttpVersion, ResponseTiming};

    #[test]
    fn real_response_keeps_first_byte_time_redirects_and_final_url() {
        let hop = RedirectHop {
            status: 302,
            location: "/b".into(),
            target_url: "http://localhost/b".into(),
        };
        let exchange = Exchange::from_http(HttpResponse {
            status: 200,
            reason: None,
            version: HttpVersion::Http2,
            final_url: "http://localhost/b".parse().unwrap(),
            redirects: vec![hop.clone()],
            headers: Vec::new(),
            body: vec![0, 1, 2],
            content_type: None,
            timing: ResponseTiming {
                ttfb: Duration::from_millis(5),
                total: Duration::from_millis(9),
            },
        });
        assert_eq!(exchange.body(), [0, 1, 2]);
        assert_eq!(exchange.transport.ttfb, Duration::from_millis(5));
        assert_eq!(exchange.transport.final_url.as_str(), "http://localhost/b");
        assert_eq!(exchange.transport.redirects, [hop]);
    }

    #[test]
    fn real_response_keeps_raw_bytes_repeated_headers_and_preview() {
        let body = br#"{"ready":true}"#.to_vec();
        let exchange = Exchange::from_http(HttpResponse {
            status: 202,
            reason: None,
            version: HttpVersion::Http11,
            final_url: "http://localhost/".parse().unwrap(),
            redirects: Vec::new(),
            headers: vec![
                ("x-repeat".into(), "one".into()),
                ("x-repeat".into(), "two".into()),
            ],
            body: body.clone(),
            content_type: Some("application/json".into()),
            timing: ResponseTiming {
                ttfb: Duration::from_millis(5),
                total: Duration::from_millis(9),
            },
        });
        assert_eq!(exchange.status_text, "202 Accepted");
        assert_eq!(exchange.http_version, "HTTP/1.1");
        assert_eq!(exchange.duration_ms, 9);
        assert_eq!(
            exchange
                .headers
                .iter()
                .map(|(_, value)| value.as_str())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_eq!(exchange.formatted, "{\n    \"ready\": true\n}");
        assert_eq!(exchange.bytes, body);
    }

    #[test]
    fn formatado_da_resposta_mantem_numeros_chaves_repetidas_e_ordem() {
        let body = r#"{"z":123456789012345678901234567890,"a":1E5,"z":[true],"m":"ç\u00e7"}"#
            .as_bytes()
            .to_vec();
        let exchange = Exchange::from_http(HttpResponse {
            status: 200,
            reason: None,
            version: HttpVersion::Http11,
            final_url: "http://localhost/".parse().unwrap(),
            redirects: Vec::new(),
            headers: Vec::new(),
            body,
            content_type: Some("application/json".into()),
            timing: ResponseTiming {
                ttfb: Duration::from_millis(5),
                total: Duration::from_millis(9),
            },
        });
        assert_eq!(
            exchange.formatted,
            "{\n    \"z\": 123456789012345678901234567890,\n    \"a\": 1E5,\n    \"z\": [\n        true\n    ],\n    \"m\": \"ç\\u00e7\"\n}"
        );
        assert!(!exchange.clipped);
    }
}
