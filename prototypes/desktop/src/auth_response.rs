//! Contexto de uma resposta de autenticação, sem depender da janela.

use std::collections::BTreeSet;

use http::header::AUTHORIZATION;
use myhttp_core::{AuthType, PreparedRequest};
use myhttp_secrets::Redactor;
use regex::Regex;
use serde_json::Value;

use crate::{
    demo::Exchange,
    store::{EffectiveAuth, FROM_VAULT, auth_label},
};

pub struct AuthContext {
    pub environment: String,
    pub authorization: String,
    pub message: Option<String>,
    pub challenges: Vec<String>,
}

/// O nome canônico do esquema de autorização, se for um dos conhecidos.
pub fn known_scheme(text: &str) -> Option<&'static str> {
    ["Basic", "Bearer", "Digest", "Negotiate", "NTLM"]
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(text))
}

/// Descreve a regra efetiva e reconhece Authorization preenchido manualmente.
pub fn describe_auth(
    request: &PreparedRequest,
    rule: &EffectiveAuth,
    redactor: &Redactor,
) -> String {
    let header = request
        .headers
        .iter()
        .find(|(name, _)| *name == AUTHORIZATION)
        .map(|(_, value)| value);
    // A linha diz quando o token enviado veio do cofre.
    if rule.kind == AuthType::Bearer
        && let Some(text) = header.and_then(|value| value.to_str().ok())
        && redactor.redact_text(text) != text
    {
        return format!("Bearer {FROM_VAULT} (origem: {})", rule.origin);
    }
    if matches!(rule.kind, AuthType::None | AuthType::Inherit)
        && let Some(value) = header
    {
        let scheme = value.to_str().ok().and_then(|value| {
            let (scheme, _) = value.split_once(char::is_whitespace)?;
            known_scheme(scheme)
        });
        return format!(
            "{} informado na requisição",
            scheme.unwrap_or("Cabeçalho Authorization")
        );
    }
    format!("{} (origem: {})", auth_label(rule.kind), rule.origin)
}

pub fn contextualize(
    exchange: &Exchange,
    authorization: &str,
    environment: &str,
    credentials: &[String],
) -> Option<AuthContext> {
    if !matches!(exchange.status, 401 | 403) {
        return None;
    }

    let safe = masker(credentials);
    Some(AuthContext {
        environment: safe(environment),
        authorization: safe(authorization),
        message: server_message(exchange, &safe),
        challenges: exchange
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
            .map(|(_, value)| safe(value))
            .collect(),
    })
}

/// Troca por `••••` cada credencial de 4 caracteres ou mais, também nas formas codificadas.
pub fn masker(credentials: &[String]) -> impl Fn(&str) -> String + Send + Sync + use<> {
    let patterns: BTreeSet<String> = credentials
        .iter()
        .filter(|value| value.trim().chars().count() >= 4)
        .flat_map(|value| {
            let encoded: String = url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
            let escaped = Value::String(value.to_owned()).to_string();
            [
                value.trim().to_owned(),
                value.clone(),
                encoded.replace('+', "%20"),
                encoded,
                escaped[1..escaped.len() - 1].to_owned(),
            ]
        })
        .collect();
    let mut patterns: Vec<_> = patterns.iter().map(String::as_str).collect();
    patterns.sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
    let matcher = (!patterns.is_empty()).then(|| {
        Regex::new(
            &patterns
                .into_iter()
                .map(regex::escape)
                .collect::<Vec<_>>()
                .join("|"),
        )
    });
    move |value: &str| match &matcher {
        Some(Ok(matcher)) => matcher.replace_all(value, "••••").into_owned(),
        // Uma credencial grande demais para o filtro não pode liberar o texto recebido.
        Some(Err(_)) if !value.is_empty() => "••••".to_owned(),
        _ => value.to_owned(),
    }
}

fn server_message(exchange: &Exchange, safe: impl FnOnce(&str) -> String) -> Option<String> {
    if exchange.clipped || exchange.is_binary {
        return None;
    }
    let body = exchange.original.trim();
    let json = serde_json::from_str::<Value>(body);
    let message = match &json {
        Ok(value) => [
            "/message",
            "/error_description",
            "/error",
            "/error/message",
            "/detail",
        ]
        .into_iter()
        .filter_map(|path| value.pointer(path)?.as_str())
        .find(|value| !value.trim().is_empty())?,
        Err(_) if !exchange.is_json && !body.starts_with(['{', '[', '<']) => body,
        Err(_) => return None,
    };
    // Limita a mensagem a uma linha curta, sem alterar o corpo da resposta.
    let message = safe(message)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!message.is_empty() && message.chars().count() <= 240).then_some(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myhttp_transport::{DEFAULT_PREVIEW_BYTES, HttpResponse, HttpVersion, ResponseTiming};
    use std::time::Duration;

    fn exchange(status: u16, body: &[u8], headers: &[(&str, &str)]) -> Exchange {
        Exchange::from_http(HttpResponse {
            status,
            reason: None,
            version: HttpVersion::Http11,
            final_url: "http://localhost/".parse().unwrap(),
            redirects: Vec::new(),
            headers: headers
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into()))
                .collect(),
            body: body.to_vec(),
            content_type: None,
            timing: ResponseTiming {
                ttfb: Duration::ZERO,
                total: Duration::ZERO,
            },
        })
    }

    #[test]
    fn the_sent_authorization_is_described_without_the_credential() {
        let mut request = PreparedRequest {
            method: http::Method::GET,
            url: "http://localhost/".parse().unwrap(),
            headers: vec![(
                http::header::AUTHORIZATION,
                http::HeaderValue::from_static("Bearer segredo-completo"),
            )],
            body: None,
        };
        let mut rule = EffectiveAuth {
            kind: AuthType::Bearer,
            origin: "Pasta Contas".into(),
            node: None,
            from_vault: false,
        };
        let plain = Redactor::default();
        let text = describe_auth(&request, &rule, &plain);
        assert!(text.contains("Pasta Contas"), "{text}");
        assert!(!text.contains("segr"), "{text}");

        // Um valor lido do cofre não mostra nem o começo.
        let vault = Redactor::new(["segredo-completo".to_owned()]);
        assert_eq!(
            describe_auth(&request, &rule, &vault),
            format!("Bearer {FROM_VAULT} (origem: Pasta Contas)")
        );

        rule.kind = AuthType::None;
        assert!(describe_auth(&request, &rule, &plain).contains("informado na requisição"));
        request.headers.clear();
        assert_eq!(
            describe_auth(&request, &rule, &plain),
            "Sem autenticação (origem: Pasta Contas)"
        );
    }

    #[test]
    fn http_denials_mask_only_the_authentication_panel() {
        for status in [401, 403] {
            let body = br#"{"message":"Recebido 1: teste\u002d42","detail":"Bearer teste-42","tentativas":1}"#;
            let mut response = exchange(
                status,
                body,
                &[
                    ("WWW-Authenticate", "Bearer realm=\"teste-42\""),
                    ("www-authenticate", "Basic realm=\"contas\""),
                    ("X-Echo", "teste-42"),
                ],
            );
            let status_text = format!("{status} Recusa teste-42");
            response.status_text.clone_from(&status_text);
            let headers = response.headers.clone();
            let formatted = response.formatted.clone();
            assert!(formatted.contains("teste-42"));
            let context = contextualize(
                &response,
                "Bearer token (origem: Pasta teste-42)",
                "Homologação teste-42",
                &["1".into(), "teste-42".into()],
            )
            .unwrap();
            assert_eq!(response.status, status);
            assert_eq!(context.environment, "Homologação ••••");
            assert_eq!(context.authorization, "Bearer token (origem: Pasta ••••)");
            assert_eq!(context.message.as_deref(), Some("Recebido 1: ••••"));
            assert_eq!(
                context.challenges,
                ["Bearer realm=\"••••\"", "Basic realm=\"contas\""]
            );
            assert_eq!(response.original.as_bytes(), body);
            assert_eq!(response.formatted, formatted);
            assert_eq!(response.bytes.as_deref(), Some(body.as_slice()));
            assert_eq!(response.headers, headers);
            assert_eq!(response.status_text, status_text);
        }
    }

    #[test]
    fn credential_length_is_counted_in_characters() {
        let response = exchange(401, "Recusado úéô e éçõá".as_bytes(), &[]);
        let context =
            contextualize(&response, "Basic", "Local", &["úéô".into(), "éçõá".into()]).unwrap();
        assert_eq!(context.message.as_deref(), Some("Recusado úéô e ••••"));
    }

    #[test]
    fn only_short_text_and_supported_json_messages_are_summarized() {
        for body in [
            "   Solicitação recusada\n  pelo servidor ",
            r#"{"error":"Solicitação recusada pelo servidor"}"#,
            r#"{"error_description":"Solicitação recusada pelo servidor"}"#,
            r#"{"error":"invalid_token","error_description":"Solicitação recusada pelo servidor"}"#,
            r#"{"error":{"message":"Solicitação recusada pelo servidor"}}"#,
            r#"{"message":42,"detail":"Solicitação recusada pelo servidor"}"#,
        ] {
            let response = exchange(403, body.as_bytes(), &[]);
            let context = contextualize(&response, "Basic", "Local", &[]).unwrap();
            assert_eq!(
                context.message.as_deref(),
                Some("Solicitação recusada pelo servidor")
            );
            assert!(context.challenges.is_empty());
            assert_eq!(response.bytes.as_deref(), Some(body.as_bytes()));
        }
        for body in [
            b"".as_slice(),
            b"\x00",
            br#"{"other":"Sem mensagem"}"#,
            &[b'x'; 241],
        ] {
            let response = exchange(401, body, &[]);
            let context = contextualize(&response, "Basic", "Local", &[]).unwrap();
            assert_eq!(context.message, None);
        }
        let response = exchange(404, b"teste-42", &[]);
        assert!(contextualize(&response, "Basic", "Local", &["teste-42".into()]).is_none());
        assert_eq!(response.original, "teste-42");
    }

    #[test]
    fn a_clipped_preview_keeps_its_bytes_and_omits_the_panel_message() {
        let mut body = vec![b'x'; DEFAULT_PREVIEW_BYTES - 5];
        body.extend_from_slice(b"teste-42");
        let response = exchange(401, &body, &[]);
        assert!(response.clipped);
        let context = contextualize(&response, "Basic", "Local", &["teste-42".into()]).unwrap();
        assert_eq!(context.message, None);
        assert_eq!(response.original.as_bytes(), &body[..DEFAULT_PREVIEW_BYTES]);
        assert_eq!(response.formatted, response.original);
        assert_eq!(response.bytes.as_deref(), Some(body.as_slice()));
    }
}
