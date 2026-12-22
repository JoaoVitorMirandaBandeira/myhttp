use std::sync::OnceLock;

use http::{HeaderName, HeaderValue, Method};
use myhttp_core::PreparedRequest;
use myhttp_transport::{
    CancelHandle, ErrorKind, HttpRuntime, TransportClient, TransportError, TransportOptions,
};

use crate::demo::{Exchange, SendError};

static HTTP: OnceLock<Result<(HttpRuntime, TransportClient), TransportError>> = OnceLock::new();

pub fn prepare(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    has_body: bool,
) -> Result<PreparedRequest, SendError> {
    if method != "GET" || has_body {
        return Err(SendError {
            title: "Requisição fora do escopo",
            detail: "O modo HTTP real desta versão aceita GET com o corpo configurado como Nenhum."
                .into(),
        });
    }

    let mut url = url::Url::parse(url)
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .ok_or_else(|| SendError {
            title: "URL inválida",
            detail: "Informe uma URL HTTP ou HTTPS sem credenciais embutidas.".into(),
        })?;
    url.set_fragment(None);

    let invalid_header = || SendError {
        title: "Cabeçalho inválido",
        detail: "Revise os nomes e valores dos cabeçalhos da requisição.".into(),
    };
    let headers = headers
        .iter()
        .map(|(name, value)| {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid_header())?;
            let mut value = HeaderValue::from_str(value).map_err(|_| invalid_header())?;
            if matches!(
                name.as_str(),
                "authorization" | "proxy-authorization" | "cookie"
            ) {
                value.set_sensitive(true);
            }
            Ok((name, value))
        })
        .collect::<Result<Vec<_>, SendError>>()?;

    Ok(PreparedRequest {
        method: Method::GET,
        url,
        headers,
        body: None,
    })
}

pub async fn send(request: PreparedRequest, cancel: CancelHandle) -> Result<Exchange, SendError> {
    let (runtime, client) = HTTP
        .get_or_init(|| {
            Ok((
                HttpRuntime::new()?,
                TransportClient::new(TransportOptions::default())?,
            ))
        })
        .as_ref()
        .map_err(transport_error)?;
    runtime
        .spawn_send(client.clone(), request, cancel)
        .recv_async()
        .await
        .map(Exchange::from_http)
        .map_err(|error| transport_error(&error))
}

fn transport_error(error: &TransportError) -> SendError {
    let title = match error.kind() {
        ErrorKind::InvalidRequest => "Requisição inválida",
        ErrorKind::Dns => "Falha de DNS",
        ErrorKind::Connect => "Falha de conexão",
        ErrorKind::Proxy => "Falha de proxy",
        ErrorKind::Tls => "Falha de TLS",
        ErrorKind::Timeout => "Tempo limite excedido",
        ErrorKind::Cancelled => "Envio cancelado",
        ErrorKind::RedirectLimit => "Limite de redirecionamentos",
        ErrorKind::BodyTooLarge => "Resposta muito grande",
        ErrorKind::Protocol => "Falha de protocolo",
    };
    SendError {
        title,
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_get_and_preserves_headers_and_query() {
        let headers = [
            ("X-Example".into(), "one".into()),
            ("X-Example".into(), "two".into()),
        ];
        let request = prepare(
            "GET",
            "http://127.0.0.1/items?q=a%2Bb#local",
            &headers,
            false,
        )
        .unwrap_or_else(|error| panic!("{}", error.detail));
        assert_eq!(request.url.as_str(), "http://127.0.0.1/items?q=a%2Bb");
        assert_eq!(request.headers.len(), 2);
        assert_eq!(request.headers[0].1, "one");
        assert_eq!(request.headers[1].1, "two");
    }

    #[test]
    fn refuses_unsupported_sends_and_invalid_headers() {
        assert!(prepare("POST", "http://localhost/", &[], false).is_err());
        assert!(prepare("GET", "http://localhost/", &[], true).is_err());
        assert!(prepare("GET", "https://user:password@localhost/", &[], false).is_err());
        let headers = [("X-Example".into(), "line\r\nbreak".into())];
        assert!(prepare("GET", "http://localhost/", &headers, false).is_err());
    }
}
