use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use myhttp_secrets::SecretValue;
use url::{Host, Url, form_urlencoded};

use crate::error::OAuthError;

/// Fluxo usado para obter o primeiro token.
#[derive(Clone, PartialEq, Eq)]
pub enum Flow {
    /// Authorization Code com PKCE (S256).
    AuthorizationCode {
        authorization_url: Url,
    },
    ClientCredentials,
}

/// Como o segredo do cliente chega ao endpoint de token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClientAuth {
    /// `client_secret_basic`.
    #[default]
    Basic,
    /// `client_secret_post`.
    Post,
}

#[derive(Clone)]
pub struct OAuthConfig {
    pub flow: Flow,
    pub token_url: Url,
    pub client_id: String,
    /// `None` é um cliente público, aceito apenas com PKCE.
    pub client_secret: Option<SecretValue>,
    pub client_auth: ClientAuth,
    pub scope: Option<String>,
}

impl OAuthConfig {
    /// Recusa o que [`crate::OAuthSession::new`] recusaria, sem criar a sessão.
    pub fn validate(&self) -> Result<(), OAuthError> {
        validate_endpoint(&self.token_url, "token")?;
        if let Flow::AuthorizationCode { authorization_url } = &self.flow {
            validate_endpoint(authorization_url, "autorização")?;
        }
        if self.client_id.is_empty() {
            return Err(OAuthError::Config("informe o `client_id`.".into()));
        }
        match &self.client_secret {
            Some(secret) if secret.is_empty() => Err(OAuthError::Config(
                "o segredo do cliente está vazio.".into(),
            )),
            None if self.flow == Flow::ClientCredentials => Err(OAuthError::Config(
                "Client Credentials exige o segredo do cliente.".into(),
            )),
            _ => Ok(()),
        }
    }

    /// Valor do `Authorization: Basic`, com os dois campos codificados como manda a RFC 6749 §2.3.1.
    pub(crate) fn basic_credentials(&self, secret: &SecretValue) -> String {
        STANDARD.encode(format!(
            "{}:{}",
            form_encode(&self.client_id),
            form_encode(secret.expose())
        ))
    }

    /// Formas em que o segredo do cliente pode voltar numa mensagem do provedor.
    pub(crate) fn secret_forms(&self) -> Vec<String> {
        self.client_secret.as_ref().map_or_else(Vec::new, |secret| {
            vec![
                secret.expose().to_owned(),
                form_encode(secret.expose()),
                self.basic_credentials(secret),
            ]
        })
    }
}

pub(crate) fn form_encode(value: &str) -> String {
    form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn validate_endpoint(url: &Url, name: &str) -> Result<(), OAuthError> {
    let loopback = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(domain)) => domain == "localhost",
        None => false,
    };
    if !(url.scheme() == "https" && url.has_host() || url.scheme() == "http" && loopback) {
        return Err(OAuthError::Config(format!(
            "o endereço de {name} precisa usar `https` (ou `http` apenas em loopback)."
        )));
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(OAuthError::Config(format!(
            "o endereço de {name} não pode ter usuário, senha ou fragmento."
        )));
    }
    Ok(())
}

/// Só origem e caminho: usuário, senha e query de um endereço podem carregar credenciais.
fn safe_url(url: &Url) -> String {
    format!("{}{}", url.origin().ascii_serialization(), url.path())
}

impl fmt::Debug for Flow {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthorizationCode { authorization_url } => formatter
                .debug_struct("AuthorizationCode")
                .field("authorization_url", &safe_url(authorization_url))
                .finish(),
            Self::ClientCredentials => formatter.write_str("ClientCredentials"),
        }
    }
}

impl fmt::Debug for OAuthConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthConfig")
            .field("flow", &self.flow)
            .field("token_url", &safe_url(&self.token_url))
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret)
            .field("client_auth", &self.client_auth)
            .field("scope", &self.scope)
            .finish()
    }
}
