//! Pedido e leitura da resposta do endpoint de token.

use http::{HeaderValue, Method, header};
use myhttp_core::PreparedRequest;
use myhttp_secrets::{Redactor, SecretValue};
use myhttp_transport::{CancelHandle, TransportClient};
use serde_json::Value;
use url::form_urlencoded;

use crate::config::{ClientAuth, OAuthConfig, form_encode};
use crate::error::{OAuthError, ProviderError, sanitize};

const MAX_SCOPE_CHARS: usize = 1024;

pub(crate) enum Grant {
    AuthorizationCode {
        code: SecretValue,
        verifier: SecretValue,
        redirect_uri: String,
    },
    RefreshToken(SecretValue),
    ClientCredentials,
}

pub(crate) struct TokenResponse {
    pub access_token: SecretValue,
    pub refresh_token: Option<SecretValue>,
    pub expires_in: Option<u64>,
    pub scope: Option<String>,
}

pub(crate) async fn request_token(
    client: &TransportClient,
    config: &OAuthConfig,
    grant: &Grant,
    previous_access: Option<&SecretValue>,
) -> Result<TokenResponse, OAuthError> {
    let request = build_request(config, grant)?;
    let response = client
        .send(&request, CancelHandle::new())
        .await
        .map_err(|error| OAuthError::Transport {
            kind: error.kind(),
            message: error.message().to_owned(),
        })?;

    let mut secrets = config.secret_forms();
    let sent: &[&SecretValue] = match grant {
        Grant::AuthorizationCode { code, verifier, .. } => &[code, verifier],
        Grant::RefreshToken(token) => &[token],
        Grant::ClientCredentials => &[],
    };
    for secret in sent.iter().copied().chain(previous_access) {
        secrets.push(secret.expose().to_owned());
        secrets.push(form_encode(secret.expose()));
    }
    parse_response(response.status, &response.body, &Redactor::new(secrets))
}

fn build_request(config: &OAuthConfig, grant: &Grant) -> Result<PreparedRequest, OAuthError> {
    let mut form = form_urlencoded::Serializer::new(String::new());
    match grant {
        Grant::AuthorizationCode {
            code,
            verifier,
            redirect_uri,
        } => {
            form.append_pair("grant_type", "authorization_code")
                .append_pair("code", code.expose())
                .append_pair("redirect_uri", redirect_uri)
                .append_pair("code_verifier", verifier.expose());
        }
        Grant::RefreshToken(token) => {
            form.append_pair("grant_type", "refresh_token")
                .append_pair("refresh_token", token.expose());
        }
        Grant::ClientCredentials => {
            form.append_pair("grant_type", "client_credentials");
            if let Some(scope) = &config.scope {
                form.append_pair("scope", scope);
            }
        }
    }

    let mut headers = vec![
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        ),
        (header::ACCEPT, HeaderValue::from_static("application/json")),
    ];
    match (&config.client_secret, config.client_auth) {
        (Some(secret), ClientAuth::Basic) => {
            let mut value =
                HeaderValue::from_str(&format!("Basic {}", config.basic_credentials(secret)))
                    .map_err(|_| OAuthError::Config("credencial do cliente inválida.".into()))?;
            value.set_sensitive(true);
            headers.push((header::AUTHORIZATION, value));
        }
        (Some(secret), ClientAuth::Post) => {
            form.append_pair("client_id", &config.client_id)
                .append_pair("client_secret", secret.expose());
        }
        (None, _) => {
            form.append_pair("client_id", &config.client_id);
        }
    }

    Ok(PreparedRequest {
        method: Method::POST,
        url: config.token_url.clone(),
        headers,
        body: Some(form.finish().into_bytes()),
    })
}

/// Nenhuma mensagem daqui repete o corpo nem o erro do `serde_json`, que citam valores recebidos.
fn parse_response(
    status: u16,
    body: &[u8],
    secrets: &Redactor,
) -> Result<TokenResponse, OAuthError> {
    if (300..400).contains(&status) {
        return Err(OAuthError::Redirect(status));
    }
    let invalid = |reason: &str| OAuthError::InvalidResponse(format!("{reason} (HTTP {status})."));
    let json: Value =
        serde_json::from_slice(body).map_err(|_| invalid("o corpo não é um JSON válido"))?;
    let text = |name: &str| {
        json.get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };

    // Há provedores que devolvem o erro com status 200.
    let success = (200..300).contains(&status);
    if let Some(error) = text("error")
        && (!success || text("access_token").is_none())
    {
        return Err(OAuthError::Provider {
            status,
            details: ProviderError::sanitized(error, text("error_description"), secrets),
        });
    }
    if !success {
        return Err(invalid("o provedor recusou sem informar o erro"));
    }

    let access_token = text("access_token")
        .filter(|token| token.bytes().all(|byte| byte.is_ascii_graphic()))
        .ok_or_else(|| invalid("`access_token` ausente ou inválido"))?;
    if !text("token_type").is_some_and(|kind| kind.eq_ignore_ascii_case("bearer")) {
        return Err(invalid("`token_type` ausente ou diferente de `Bearer`"));
    }
    // Alguns provedores mandam o número como texto.
    let expires_in = match json.get("expires_in") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .or_else(|| value.as_str()?.parse().ok())
                .ok_or_else(|| invalid("`expires_in` inválido"))?,
        ),
    };

    Ok(TokenResponse {
        access_token: SecretValue::new(access_token),
        refresh_token: text("refresh_token").map(SecretValue::new),
        expires_in,
        scope: text("scope").map(|scope| sanitize(scope, MAX_SCOPE_CHARS, secrets)),
    })
}
