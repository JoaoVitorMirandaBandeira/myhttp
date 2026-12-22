use std::time::Duration;

use myhttp_core::PreparedRequest;
use myhttp_transport::{DEFAULT_PREVIEW_BYTES, HttpResponse, RedirectHop};
use serde_json::{Value, json};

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
    pub http_version: Option<&'static str>,
    pub original: String,
    pub formatted: String,
    pub headers: Vec<(String, String)>,
    pub bytes: Option<Vec<u8>>,
    pub is_binary: bool,
    pub is_json: bool,
    pub clipped: bool,
    /// Ausente na simulação.
    pub transport: Option<Transport>,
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

pub enum Payload {
    Object(Result<Value, String>),
    Binary,
    GraphQl(Result<Value, String>),
}

pub struct SimulatedRequest<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(String, String)],
    pub payload: Payload,
}

/// Entrega à API demo o que o núcleo preparou; o `Content-Type` diz como ler o corpo.
pub fn simulate_prepared(request: &PreparedRequest) -> Result<Exchange, SendError> {
    let headers: Vec<(String, String)> = request
        .headers
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect();
    let content_type = headers
        .iter()
        .find(|(name, _)| name == "content-type")
        .map_or("", |(_, value)| {
            value.split(';').next().unwrap_or_default().trim()
        });
    let body = request.body.as_deref().unwrap_or_default();
    let json = || {
        if body.is_empty() {
            Ok(json!({}))
        } else {
            serde_json::from_slice(body).map_err(|_| "JSON inválido".to_owned())
        }
    };
    let payload = match content_type {
        _ if request.body.is_none() => Payload::Object(Ok(json!({}))),
        "application/json" => Payload::Object(json()),
        "application/graphql" => Payload::GraphQl(json()),
        "application/octet-stream" => Payload::Binary,
        "application/x-www-form-urlencoded" => Payload::Object(Ok(Value::Object(
            url::form_urlencoded::parse(body)
                .map(|(name, value)| (name.into_owned(), Value::String(value.into_owned())))
                .collect(),
        ))),
        other => Payload::Object(Err(format!("A API demo espera JSON, recebeu {other}"))),
    };
    simulate(SimulatedRequest {
        method: request.method.as_str(),
        url: request.url.as_str(),
        headers: &headers,
        payload,
    })
}

pub fn simulate(request: SimulatedRequest<'_>) -> Result<Exchange, SendError> {
    let url = url::Url::parse(request.url)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
        .filter(|_| request.url.starts_with("http://") || request.url.starts_with("https://"))
        .ok_or_else(|| SendError {
            title: "URL inválida",
            detail: "Use uma URL completa, começando com http:// ou https://.".to_owned(),
        })?;
    let path = url.path();
    let authorized = request.headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("Authorization") && value == "Bearer demo-token"
    });
    let (status, body) = if path.starts_with("/contas") && !authorized {
        (401, Some(json!({ "error": "Token ausente ou inválido" })))
    } else if request.method == "GET" && has_id(path, "/contas/") {
        (
            200,
            Some(json!({
                "id": 42, "titular": "Ana Souza", "status": "ativa",
                "limites": { "diario": 5000, "mensal": 40000 }, "criadaEm": "2026-03-14T10:22:00Z"
            })),
        )
    } else if (request.method, path) == ("POST", "/contas") {
        match request.payload {
            Payload::Object(Ok(body)) => {
                let mut data = json!({ "id": 43, "status": "ativa" });
                if let Value::Object(body) = body {
                    data.as_object_mut().unwrap().extend(body);
                }
                (201, Some(data))
            }
            Payload::Object(Err(error)) => (400, Some(json!({ "erro": error }))),
            Payload::Binary => (
                400,
                Some(json!({ "erro": "Tipo de corpo não aceito por esta rota: binary" })),
            ),
            Payload::GraphQl(body) => {
                let error = body.err().unwrap_or_else(|| {
                    "Tipo de corpo não aceito por esta rota: graphql".to_owned()
                });
                (400, Some(json!({ "erro": error })))
            }
        }
    } else if (request.method, path) == ("GET", "/usuarios") {
        (
            200,
            Some(json!({ "pagina": 1, "itens": [
            { "id": 7, "nome": "Bruno Lima" }, { "id": 8, "nome": "Carla Dias" }
        ], "total": 2 })),
        )
    } else if has_id(path, "/usuarios/") && matches!(request.method, "PUT" | "PATCH") {
        (200, Some(json!({ "id": 7, "atualizado": true })))
    } else if request.method == "DELETE" && has_id(path, "/usuarios/") {
        (204, None)
    } else {
        (
            404,
            Some(json!({ "erro": "Rota não encontrada", "caminho": path })),
        )
    };
    Ok(Exchange::new(status, body))
}

fn has_id(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

impl Exchange {
    pub fn from_http(response: HttpResponse) -> Self {
        let preview = response.preview(DEFAULT_PREVIEW_BYTES);
        let original = preview.text.unwrap_or_default();
        let is_json = preview.pretty_json.is_some();
        let mut formatted = preview.pretty_json.map_or_else(
            || original.clone(),
            |pretty| crate::json_format::format_json(&pretty).unwrap_or(pretty),
        );
        let format_clipped = is_json
            && formatted
                .match_indices('\n')
                .nth(1_999)
                .map(|(offset, _)| offset)
                .is_some_and(|offset| {
                    formatted.truncate(offset);
                    true
                });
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
            http_version: Some(response.version.as_str()),
            original,
            formatted,
            headers: response.headers,
            bytes: Some(response.body),
            is_binary: preview.is_binary,
            is_json,
            clipped: preview.clipped || format_clipped,
            transport: Some(Transport {
                ttfb: response.timing.ttfb,
                final_url: response.final_url,
                redirects: response.redirects,
            }),
        }
    }

    /// O corpo inteiro, como foi recebido.
    pub fn body(&self) -> &[u8] {
        self.bytes.as_deref().unwrap_or(self.original.as_bytes())
    }

    pub fn body_len(&self) -> usize {
        self.body().len()
    }

    fn new(status: u16, body: Option<Value>) -> Self {
        let status_text = match status {
            200 => "200 OK",
            201 => "201 Created",
            204 => "204 No Content",
            400 => "400 Bad Request",
            401 => "401 Unauthorized",
            403 => "403 Forbidden",
            _ => "404 Not Found",
        };
        let now = chrono::Utc::now();
        let mut headers = Vec::new();
        if body.is_some() {
            headers.push(("Content-Type", "application/json; charset=utf-8".into()));
        }
        let original = body.as_ref().map(Value::to_string).unwrap_or_default();
        let formatted = body
            .as_ref()
            .map(|body| {
                crate::json_format::format_json(&body.to_string())
                    .unwrap_or_else(|_| body.to_string())
            })
            .unwrap_or_default();
        headers.extend([
            ("Content-Length", original.len().to_string()),
            ("Date", now.format("%a, %d %b %Y %T GMT").to_string()),
            ("Server", "demo/1.0".into()),
            ("Cache-Control", "no-store".into()),
            (
                "X-Request-Id",
                format!("{:08x}", now.timestamp_subsec_nanos()),
            ),
        ]);
        if status == 401 {
            headers.push(("WWW-Authenticate", "Bearer realm=\"demo\"".into()));
        }
        Self {
            status,
            status_text: status_text.into(),
            duration_ms: u128::from(80 + now.timestamp_subsec_micros() % 180),
            http_version: None,
            original,
            formatted,
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.into(), value))
                .collect(),
            bytes: None,
            is_binary: false,
            is_json: body.is_some(),
            clipped: false,
            transport: None,
        }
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
        let transport = exchange.transport.unwrap();
        assert_eq!(transport.ttfb, Duration::from_millis(5));
        assert_eq!(transport.final_url.as_str(), "http://localhost/b");
        assert_eq!(transport.redirects, [hop]);

        let simulated = Exchange::new(200, Some(json!({"a": 1})));
        assert_eq!(simulated.formatted, "{\n    \"a\": 1\n}");
        assert_eq!(simulated.body(), br#"{"a":1}"#);
        assert!(simulated.transport.is_none());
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
        assert_eq!(exchange.http_version, Some("HTTP/1.1"));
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
        assert_eq!(exchange.bytes, Some(body));
    }

    fn send(method: &str, path: &str, token: &str, payload: Payload) -> Exchange {
        simulate(SimulatedRequest {
            method,
            url: &format!("http://localhost:8080{path}"),
            headers: &[("Authorization".into(), format!("Bearer {token}"))],
            payload,
        })
        .ok()
        .unwrap()
    }

    #[test]
    fn account_routes_require_the_demo_token_and_echo_the_payload() {
        let denied = send(
            "GET",
            "/contas/42",
            "{{token}}",
            Payload::Object(Ok(json!({}))),
        );
        assert_eq!(denied.status, 401);
        assert!(
            denied
                .headers
                .iter()
                .any(|(key, _)| *key == "WWW-Authenticate")
        );

        let ok = send(
            "GET",
            "/contas/42?expand=limites",
            "demo-token",
            Payload::Object(Ok(json!({}))),
        );
        assert_eq!(ok.status, 200);
        let created = send(
            "POST",
            "/contas",
            "demo-token",
            Payload::Object(Ok(json!({"titular": "Ana"}))),
        );
        assert_eq!(created.status, 201);
        assert!(created.original.contains("\"titular\":\"Ana\""));
        assert_eq!(
            send("POST", "/contas", "demo-token", Payload::Binary).status,
            400
        );
        assert_eq!(
            send(
                "POST",
                "/contas",
                "demo-token",
                Payload::GraphQl(Ok(json!({})))
            )
            .status,
            400
        );
    }

    #[test]
    fn deletion_has_no_body() {
        let deleted = send("DELETE", "/usuarios/7", "", Payload::Object(Ok(json!({}))));
        assert_eq!(deleted.status, 204);
        assert!(deleted.original.is_empty());
    }

    #[test]
    fn prepared_bodies_reach_the_demo_according_to_their_content_type() {
        let send = |content_type: &'static str, body: &str| {
            let request = PreparedRequest {
                method: http::Method::POST,
                url: "http://localhost/contas".parse().unwrap(),
                headers: vec![
                    (
                        http::header::AUTHORIZATION,
                        http::HeaderValue::from_static("Bearer demo-token"),
                    ),
                    (
                        http::header::CONTENT_TYPE,
                        http::HeaderValue::from_static(content_type),
                    ),
                ],
                body: Some(body.into()),
            };
            simulate_prepared(&request).ok().unwrap()
        };
        for (content_type, body) in [
            ("application/json", r#"{"titular":"Ana"}"#),
            ("application/x-www-form-urlencoded", "titular=Ana"),
        ] {
            let created = send(content_type, body);
            assert_eq!(created.status, 201, "{content_type}");
            assert!(created.original.contains("\"titular\":\"Ana\""));
        }
        assert_eq!(send("text/plain; charset=utf-8", "Ana").status, 400);
        assert_eq!(send("application/json", "{").status, 400);
    }
}
