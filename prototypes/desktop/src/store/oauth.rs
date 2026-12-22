//! Configurações de OAuth 2 no arquivo, em `desktop_oauth`: nada ali é segredo. O segredo
//! do cliente e os tokens ficam no cofre; o arquivo guarda as referências e os metadados.

use myhttp_oauth::{ClientAuth, Flow, OAuthConfig, TokenMetadata};
use myhttp_secrets::{SecretRef, SecretValue};
use serde_json::{Value, json};
use url::Url;

use super::{Store, fresh_id};

const PROFILES: &str = "desktop_oauth";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlowKind {
    #[default]
    AuthorizationCode,
    ClientCredentials,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// Nomeia os itens do cofre: `<id>.access`, `<id>.refresh` e `<id>.client`.
    pub id: String,
    pub name: String,
    pub flow: FlowKind,
    /// Só no Authorization Code.
    pub authorization_url: String,
    pub token_url: String,
    pub client_id: String,
    pub client_auth: ClientAuth,
    pub scope: String,
    /// Porta do retorno local; 0 escolhe uma livre.
    pub port: u16,
    /// Caminho do retorno local.
    pub path: String,
    pub client_secret: Option<SecretRef>,
    pub metadata: TokenMetadata,
}

impl Profile {
    pub fn new() -> Self {
        Self {
            id: format!("oauth.{}", fresh_id()),
            name: "Nova configuração".to_owned(),
            flow: FlowKind::default(),
            authorization_url: String::new(),
            token_url: String::new(),
            client_id: String::new(),
            client_auth: ClientAuth::default(),
            scope: String::new(),
            port: 0,
            path: "/callback".to_owned(),
            client_secret: None,
            metadata: TokenMetadata::default(),
        }
    }

    /// O que uma requisição usa como token Bearer.
    pub fn token_reference(&self) -> String {
        format!("myhttp-secret://keyring/{}.access", self.id)
    }

    pub fn has_tokens(&self) -> bool {
        self.metadata.access_token.is_some() || self.metadata.refresh_token.is_some()
    }

    /// Os tokens de um provedor ou cliente não servem, nem podem ser enviados, a outro.
    pub fn same_provider(&self, other: &Self) -> bool {
        self.flow == other.flow
            && self.token_url == other.token_url
            && self.client_id == other.client_id
            && (self.flow == FlowKind::ClientCredentials
                || self.authorization_url == other.authorization_url)
    }

    pub fn config(&self, client_secret: Option<SecretValue>) -> Result<OAuthConfig, String> {
        let url = |text: &str, name: &str| {
            Url::parse(text).map_err(|_| format!("Informe uma URL de {name} válida."))
        };
        Ok(OAuthConfig {
            flow: match self.flow {
                FlowKind::AuthorizationCode => Flow::AuthorizationCode {
                    authorization_url: url(&self.authorization_url, "autorização")?,
                },
                FlowKind::ClientCredentials => Flow::ClientCredentials,
            },
            token_url: url(&self.token_url, "token")?,
            client_id: self.client_id.clone(),
            client_secret,
            client_auth: self.client_auth,
            scope: Some(self.scope.clone()).filter(|scope| !scope.is_empty()),
        })
    }

    fn to_value(&self) -> Result<Value, String> {
        let metadata = serde_json::to_value(&self.metadata).map_err(|error| error.to_string())?;
        Ok(json!({
            "id": self.id,
            "name": self.name,
            "flow": match self.flow {
                FlowKind::AuthorizationCode => "authorization_code",
                FlowKind::ClientCredentials => "client_credentials",
            },
            "authorization_url": self.authorization_url,
            "token_url": self.token_url,
            "client_id": self.client_id,
            "client_auth": match self.client_auth {
                ClientAuth::Basic => "basic",
                ClientAuth::Post => "post",
            },
            "scope": self.scope,
            "port": self.port,
            "path": self.path,
            "client_secret": self.client_secret.as_ref().map(ToString::to_string),
            "token": metadata,
        }))
    }

    fn from_value(value: &Value) -> Option<Self> {
        let text = |name: &str| value.get(name)?.as_str().map(str::to_owned);
        let id = text("id")?;
        SecretRef::keyring(format!("{id}.refresh")).ok()?;
        // Só os itens desta configuração: outra referência enviaria ou apagaria um segredo
        // alheio.
        let own = |reference: &Option<SecretRef>, suffix: &str| match reference {
            None => true,
            Some(SecretRef::Keyring { id: item } | SecretRef::Session { id: item }) => {
                *item == format!("{id}.{suffix}")
            }
            Some(SecretRef::Env { .. }) => false,
        };
        let client_secret = match value.get("client_secret")? {
            Value::Null => None,
            reference => Some(SecretRef::parse(reference.as_str()?).ok()?),
        };
        let metadata: TokenMetadata = serde_json::from_value(value.get("token")?.clone()).ok()?;
        if !own(&client_secret, "client")
            || !own(&metadata.access_token, "access")
            || !own(&metadata.refresh_token, "refresh")
        {
            return None;
        }
        Some(Self {
            name: text("name")?,
            flow: match text("flow")?.as_str() {
                "authorization_code" => FlowKind::AuthorizationCode,
                "client_credentials" => FlowKind::ClientCredentials,
                _ => return None,
            },
            authorization_url: text("authorization_url")?,
            token_url: text("token_url")?,
            client_id: text("client_id")?,
            client_auth: match text("client_auth")?.as_str() {
                "basic" => ClientAuth::Basic,
                "post" => ClientAuth::Post,
                _ => return None,
            },
            scope: text("scope")?,
            port: value.get("port")?.as_u64()?.try_into().ok()?,
            path: text("path")?,
            client_secret,
            metadata,
            id,
        })
    }
}

impl Store {
    /// Um campo em formato desconhecido é recusado, para não ser sobrescrito.
    pub fn oauth_profiles(&self) -> Result<Vec<Profile>, String> {
        let unknown = || {
            format!("O campo {PROFILES} do arquivo está em um formato desconhecido e foi mantido.")
        };
        let Some(value) = self.workspace.extra.get(PROFILES) else {
            return Ok(Vec::new());
        };
        let mut profiles: Vec<Profile> = Vec::new();
        for item in value.as_array().ok_or_else(unknown)? {
            let profile = Profile::from_value(item).ok_or_else(unknown)?;
            if profiles.iter().any(|other| other.id == profile.id) {
                return Err(unknown());
            }
            profiles.push(profile);
        }
        Ok(profiles)
    }

    /// Inclui ou atualiza uma configuração. Chaves que este programa não conhece ficam.
    pub fn save_oauth_profile(&mut self, profile: &Profile) -> Result<(), String> {
        let at = self
            .oauth_profiles()?
            .iter()
            .position(|other| other.id == profile.id);
        let mut next = self.workspace.clone();
        let list = next
            .extra
            .entry(PROFILES.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or("Formato desconhecido.")?;
        let value = profile.to_value()?;
        match at {
            Some(at) => match (list[at].as_object_mut(), value) {
                (Some(saved), Value::Object(value)) => saved.extend(value),
                (_, value) => list[at] = value,
            },
            None => list.push(value),
        }
        self.write(next)
    }
}
