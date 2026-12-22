use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use myhttp_secrets::{SecretError, SecretRef, SecretResolver, SecretValue, StoredIn};
use myhttp_transport::{RedirectPolicy, TransportClient, TransportOptions};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::callback::{self, CallbackOptions, Expected};
use crate::config::{Flow, OAuthConfig};
use crate::error::OAuthError;
use crate::token::{Grant, request_token};

/// Antecedência com que o token é renovado antes de vencer.
pub const RENEWAL_MARGIN: Duration = Duration::from_secs(30);
const MAX_TOKEN_BODY_BYTES: usize = 64 * 1024;

/// Relógio injetável, para testar vencimento sem esperar.
pub type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// Última falha, sem segredos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub message: String,
    pub requires_authorization: bool,
}

/// O que se pode gravar fora do cofre: nenhum campo contém um token.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenMetadata {
    pub token_type: Option<String>,
    pub scope: Option<String>,
    /// Segundos desde a época Unix. `None` quando o provedor não informa validade.
    pub expires_at: Option<u64>,
    pub access_token: Option<SecretRef>,
    pub refresh_token: Option<SecretRef>,
    pub last_failure: Option<Failure>,
}

/// Diagnóstico para exibição.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TokenState {
    NoToken,
    Valid {
        expires_at: Option<u64>,
    },
    Expired {
        expires_at: u64,
    },
    /// Há um pedido de token em andamento.
    Refreshing,
    NeedsAuthorization {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

impl TokenMetadata {
    /// Diagnóstico só pelos metadados, em segundos desde a época Unix. Não consulta o cofre.
    pub fn state(&self, now: u64) -> TokenState {
        let expired = self.expires_at.filter(|expires_at| now >= *expires_at);
        let usable = self.access_token.is_some() && expired.is_none();
        // Com um token que ainda serve, a falha fica só em `last_failure`.
        if let Some(failure) = &self.last_failure
            && (failure.requires_authorization || !usable)
        {
            let reason = failure.message.clone();
            return if failure.requires_authorization {
                TokenState::NeedsAuthorization { reason }
            } else {
                TokenState::Failed { reason }
            };
        }
        if self.access_token.is_none() {
            return TokenState::NoToken;
        }
        match expired {
            Some(expires_at) => TokenState::Expired { expires_at },
            None => TokenState::Valid {
                expires_at: self.expires_at,
            },
        }
    }
}

/// Autorização aberta: o servidor de retorno já escuta. Descartar o valor libera a porta.
pub struct PendingAuthorization {
    /// Sessão que criou a autorização; só ela (ou um clone) pode concluí-la.
    owner: Weak<Inner>,
    listener: TcpListener,
    authorization_url: Url,
    redirect_uri: String,
    path: String,
    state: SecretValue,
    verifier: SecretValue,
    timeout: Duration,
}

impl PendingAuthorization {
    /// Endereço que a interface deve abrir no navegador.
    pub fn authorization_url(&self) -> &Url {
        &self.authorization_url
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }
}

impl fmt::Debug for PendingAuthorization {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PendingAuthorization")
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Shared {
    metadata: TokenMetadata,
    /// Avança a cada renovação concluída, com sucesso ou não.
    generation: u64,
    renewal_error: Option<OAuthError>,
}

struct Inner {
    config: OAuthConfig,
    id: String,
    resolver: Arc<SecretResolver>,
    client: TransportClient,
    clock: Clock,
    shared: Mutex<Shared>,
    /// Serializa pedidos de token e gravações no cofre.
    renewal: Arc<tokio::sync::Mutex<()>>,
    busy: AtomicBool,
}

/// Tokens de uma configuração OAuth. Clones compartilham o mesmo estado.
#[derive(Clone)]
pub struct OAuthSession {
    inner: Arc<Inner>,
}

impl fmt::Debug for OAuthSession {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthSession")
            .field("id", &self.inner.id)
            .field("config", &self.inner.config)
            .field("metadata", &self.metadata())
            .finish_non_exhaustive()
    }
}

impl OAuthSession {
    /// `id` nomeia os itens do cofre (`<id>.access` e `<id>.refresh`).
    ///
    /// Mantenha um clone do `resolver` fora do contexto assíncrono: o cofre do Linux tem um
    /// runtime próprio, que não pode ser descartado dentro de outro.
    pub fn new(
        config: OAuthConfig,
        id: &str,
        resolver: Arc<SecretResolver>,
        mut transport: TransportOptions,
        metadata: TokenMetadata,
        clock: Clock,
    ) -> Result<Self, OAuthError> {
        config.validate()?;
        for (suffix, reference) in [
            ("access", &metadata.access_token),
            ("refresh", &metadata.refresh_token),
        ] {
            let item = format!("{id}.{suffix}");
            SecretRef::keyring(item.as_str())
                .map_err(|error| OAuthError::Config(error.to_string()))?;
            let own = match reference {
                None => true,
                Some(SecretRef::Keyring { id } | SecretRef::Session { id }) => *id == item,
                Some(SecretRef::Env { .. }) => false,
            };
            if !own {
                return Err(OAuthError::Config(format!(
                    "a referência do token `{suffix}` nos metadados não é desta sessão (esperado o item `{item}`)."
                )));
            }
        }
        transport.redirect_policy = RedirectPolicy::None;
        transport.max_body_bytes = transport.max_body_bytes.min(MAX_TOKEN_BODY_BYTES);
        // `http` só é aceito em loopback; por um proxy, o segredo sairia da máquina em claro.
        if config.token_url.scheme() == "http" {
            transport.proxy = None;
        }
        let client = TransportClient::new(transport)
            .map_err(|error| OAuthError::Config(error.to_string()))?;
        Ok(Self {
            inner: Arc::new(Inner {
                config,
                id: id.to_owned(),
                resolver,
                client,
                clock,
                shared: Mutex::new(Shared {
                    metadata,
                    ..Shared::default()
                }),
                renewal: Arc::default(),
                busy: AtomicBool::new(false),
            }),
        })
    }

    /// Cópia dos metadados, para persistir.
    pub fn metadata(&self) -> TokenMetadata {
        self.inner.shared().metadata.clone()
    }

    pub fn state(&self) -> TokenState {
        if self.inner.busy.load(Ordering::SeqCst) {
            return TokenState::Refreshing;
        }
        let now = self.inner.now();
        self.inner.shared().metadata.state(now)
    }

    /// Abre o servidor de retorno e monta a URL de autorização com PKCE S256.
    pub async fn begin_authorization(
        &self,
        options: CallbackOptions,
    ) -> Result<PendingAuthorization, OAuthError> {
        let config = &self.inner.config;
        let Flow::AuthorizationCode { authorization_url } = &config.flow else {
            return Err(OAuthError::Config(
                "este fluxo não usa autorização pelo navegador.".into(),
            ));
        };
        let (listener, port) = callback::bind(&options).await?;
        let redirect_uri = format!("http://127.0.0.1:{port}{}", options.path);
        // O navegador reescreve o caminho; comparar com a forma já codificada.
        let path = Url::parse(&redirect_uri)
            .map_err(|_| OAuthError::Config("caminho de retorno inválido.".into()))?
            .path()
            .to_owned();
        let state = random_token()?;
        let verifier = random_token()?;
        let challenge = URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.expose().as_bytes()));

        let mut url = authorization_url.clone();
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("client_id", &config.client_id)
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("state", state.expose())
                .append_pair("code_challenge", &challenge)
                .append_pair("code_challenge_method", "S256");
            if let Some(scope) = &config.scope {
                query.append_pair("scope", scope);
            }
        }
        Ok(PendingAuthorization {
            owner: Arc::downgrade(&self.inner),
            listener,
            authorization_url: url,
            redirect_uri,
            path,
            state,
            verifier,
            timeout: options.timeout,
        })
    }

    /// Espera o retorno do navegador, troca o código e guarda os tokens.
    pub async fn finish_authorization(
        &self,
        pending: PendingAuthorization,
        cancel: &CancellationToken,
    ) -> Result<(), OAuthError> {
        if !Weak::ptr_eq(&pending.owner, &Arc::downgrade(&self.inner)) {
            return Err(OAuthError::Config(
                "esta autorização foi iniciada em outra sessão.".into(),
            ));
        }
        let expected = Expected {
            path: pending.path,
            state: pending.state,
            secrets: self.inner.config.secret_forms(),
        };
        let code =
            callback::wait_for_code(pending.listener, expected, pending.timeout, cancel).await;
        let code = code.inspect_err(|error| {
            if *error != OAuthError::Cancelled {
                self.inner.record_failure(error.to_string(), false);
            }
        })?;
        let grant = Grant::AuthorizationCode {
            code,
            verifier: pending.verifier,
            redirect_uri: pending.redirect_uri,
        };
        let guard = self.lock(cancel).await?;
        let task =
            tokio::spawn(Arc::clone(&self.inner).run(guard, grant, None, Some(cancel.clone())));
        task.await.map_err(|_| OAuthError::Internal)??;
        Ok(())
    }

    /// Devolve um token de acesso utilizável, renovando-o se estiver para vencer.
    ///
    /// Em Client Credentials também obtém o primeiro. Cancelar encerra a espera; uma renovação
    /// já enviada segue até o fim, para não perder um `refresh_token` rotacionado.
    pub async fn access_token(
        &self,
        cancel: &CancellationToken,
    ) -> Result<SecretValue, OAuthError> {
        self.token(cancel, false).await
    }

    /// Como [`Self::access_token`], mas pede um token novo mesmo que o atual ainda sirva.
    ///
    /// No Authorization Code sem `refresh_token`, devolve [`OAuthError::NeedsAuthorization`].
    pub async fn renew(&self, cancel: &CancellationToken) -> Result<SecretValue, OAuthError> {
        self.token(cancel, true).await
    }

    /// Espera terminar um pedido já enviado, inclusive um cuja espera foi cancelada. Depois,
    /// [`Self::metadata`] traz o resultado dele.
    pub async fn settled(&self) {
        drop(self.inner.renewal.lock().await);
    }

    async fn token(
        &self,
        cancel: &CancellationToken,
        force: bool,
    ) -> Result<SecretValue, OAuthError> {
        if cancel.is_cancelled() {
            return Err(OAuthError::Cancelled);
        }
        let inner = &self.inner;
        let seen = inner.shared().generation;
        let guard = self.lock(cancel).await?;
        let (metadata, generation, renewal_error) = {
            let shared = inner.shared();
            (
                shared.metadata.clone(),
                shared.generation,
                shared.renewal_error.clone(),
            )
        };
        // Outra chamada renovou enquanto esta esperava: vale o resultado dela.
        let renewed = generation != seen;
        if renewed && let Some(error) = renewal_error {
            return Err(error);
        }

        // Em Client Credentials, basta pedir outro token se o cofre estiver fechado.
        let replaceable = inner.config.flow == Flow::ClientCredentials;
        let access = inner
            .read(metadata.access_token.clone(), replaceable)
            .await?;
        if access.is_none() {
            inner.shared().metadata.access_token = None;
        }
        let now = inner.now();
        let expires_within = |margin: u64| {
            metadata
                .expires_at
                .is_some_and(|expires_at| now.saturating_add(margin) >= expires_at)
        };
        if let Some(token) = &access
            && (renewed || !force && !expires_within(RENEWAL_MARGIN.as_secs()))
        {
            return Ok(token.clone());
        }

        let grant = match inner.config.flow {
            Flow::ClientCredentials => Grant::ClientCredentials,
            Flow::AuthorizationCode { .. } => {
                if let Some(refresh) = inner.read(metadata.refresh_token.clone(), false).await? {
                    Grant::RefreshToken(refresh)
                } else {
                    inner.shared().metadata.refresh_token = None;
                    // Sem como renovar, o token atual serve até vencer de fato.
                    return match access {
                        Some(token) if !force && !expires_within(0) => Ok(token),
                        _ => Err(OAuthError::NeedsAuthorization(
                            metadata
                                .last_failure
                                .filter(|failure| failure.requires_authorization)
                                .map_or_else(
                                    || {
                                        if force {
                                            "não há `refresh_token` para renovar sem o navegador."
                                        } else {
                                            "não há token válido nem como renová-lo."
                                        }
                                        .to_owned()
                                    },
                                    |failure| failure.message,
                                ),
                        )),
                    };
                }
            }
        };

        let task = tokio::spawn(Arc::clone(inner).run(guard, grant, access, None));
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(OAuthError::Cancelled),
            result = task => result.map_err(|_| OAuthError::Internal)?,
        }
    }

    async fn lock(&self, cancel: &CancellationToken) -> Result<OwnedMutexGuard<()>, OAuthError> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(OAuthError::Cancelled),
            guard = Arc::clone(&self.inner.renewal).lock_owned() => Ok(guard),
        }
    }
}

/// Mantém o estado "renovando" enquanto existir.
struct Busy<'a>(&'a AtomicBool);

impl<'a> Busy<'a> {
    fn start(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self(flag)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Inner {
    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().expect("lock do estado OAuth")
    }

    fn now(&self) -> u64 {
        (self.clock)()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs())
    }

    /// A exigência de nova autorização só sai com um pedido de token bem-sucedido.
    fn record_failure(&self, message: String, requires_authorization: bool) {
        let mut shared = self.shared();
        let last_failure = &mut shared.metadata.last_failure;
        let pending = last_failure
            .as_ref()
            .is_some_and(|failure| failure.requires_authorization);
        *last_failure = Some(Failure {
            message,
            requires_authorization: requires_authorization || pending,
        });
    }

    /// Pede o token e registra o resultado antes de liberar quem espera.
    async fn run(
        self: Arc<Self>,
        guard: OwnedMutexGuard<()>,
        grant: Grant,
        previous_access: Option<SecretValue>,
        abort: Option<CancellationToken>,
    ) -> Result<SecretValue, OAuthError> {
        let busy = Busy::start(&self.busy);
        let mut result = self.exchange(&grant, previous_access, abort).await;
        let renewal = !matches!(grant, Grant::AuthorizationCode { .. });
        match &result {
            Ok(_) => {
                let mut shared = self.shared();
                shared.generation += 1;
                shared.renewal_error = None;
            }
            Err(OAuthError::Cancelled) => {}
            Err(error) => {
                let reason = error.to_string();
                let revoked = matches!(grant, Grant::RefreshToken(_))
                    && matches!(error, OAuthError::Provider { details, .. } if details.error == "invalid_grant");
                self.record_failure(reason.clone(), revoked);
                if revoked {
                    self.shared().metadata.refresh_token = None;
                    result = Err(OAuthError::NeedsAuthorization(reason));
                }
                if renewal {
                    let mut shared = self.shared();
                    shared.generation += 1;
                    shared.renewal_error = result.as_ref().err().cloned();
                }
            }
        }
        drop(busy);
        drop(guard);
        result
    }

    async fn exchange(
        &self,
        grant: &Grant,
        previous_access: Option<SecretValue>,
        abort: Option<CancellationToken>,
    ) -> Result<SecretValue, OAuthError> {
        // Contar a validade a partir do envio erra para o lado seguro.
        let requested_at = self.now();
        let request = request_token(&self.client, &self.config, grant, previous_access.as_ref());
        let response = match abort {
            Some(cancel) => tokio::select! {
                biased;
                () = cancel.cancelled() => Err(OAuthError::Cancelled),
                response = request => response,
            },
            None => request.await,
        }?;

        let access = response.access_token.clone();
        let refresh = response
            .refresh_token
            .filter(|_| !matches!(grant, Grant::ClientCredentials));
        let id = self.id.clone();
        let (access_ref, refresh_ref) = self
            .vault(move |resolver| {
                let store = |suffix: &str, value: SecretValue| -> Result<SecretRef, SecretError> {
                    let item = format!("{id}.{suffix}");
                    let label = format!("myhttp OAuth 2 ({item})");
                    let (reference, stored) =
                        resolver.store_or_session(&item, &label, value.clone())?;
                    // Uma cópia antiga em memória voltaria a valer com o cofre bloqueado.
                    if stored == StoredIn::Keyring
                        && resolver
                            .resolve(&SecretRef::session(item.as_str())?)
                            .is_ok()
                    {
                        resolver.set_session_secret(&item, value);
                    }
                    Ok(reference)
                };
                // A renovação é gravada primeiro: é a que não se recupera se algo falhar.
                let refresh_ref = refresh.map(|value| store("refresh", value)).transpose()?;
                Ok((store("access", response.access_token)?, refresh_ref))
            })
            .await?;

        let mut shared = self.shared();
        let metadata = &mut shared.metadata;
        let refreshing = matches!(grant, Grant::RefreshToken(_));
        metadata.refresh_token =
            refresh_ref.or_else(|| metadata.refresh_token.take().filter(|_| refreshing));
        metadata.scope = response.scope.or_else(|| {
            if refreshing {
                metadata.scope.take()
            } else {
                self.config.scope.clone()
            }
        });
        metadata.token_type = Some("Bearer".to_owned());
        metadata.expires_at = response
            .expires_in
            .map(|seconds| requested_at.saturating_add(seconds));
        metadata.access_token = Some(access_ref);
        metadata.last_failure = None;
        Ok(access)
    }

    /// O cofre do Linux bloqueia a thread com um runtime próprio: nunca chamar direto.
    async fn vault<T: Send + 'static>(
        &self,
        job: impl FnOnce(&SecretResolver) -> Result<T, SecretError> + Send + 'static,
    ) -> Result<T, OAuthError> {
        let resolver = Arc::clone(&self.resolver);
        tokio::task::spawn_blocking(move || job(&resolver))
            .await
            .map_err(|_| OAuthError::Internal)?
            .map_err(|error| OAuthError::Vault(error.to_string()))
    }

    /// `None` quando não há referência ou o item sumiu (sessão encerrada, por exemplo).
    /// Com `replaceable`, um cofre fechado também conta como item ausente.
    async fn read(
        &self,
        reference: Option<SecretRef>,
        replaceable: bool,
    ) -> Result<Option<SecretValue>, OAuthError> {
        let Some(reference) = reference else {
            return Ok(None);
        };
        self.vault(move |resolver| match resolver.resolve(&reference) {
            Ok(value) => Ok(Some(value)),
            Err(SecretError::NotFound(_)) => Ok(None),
            Err(SecretError::VaultLocked { .. } | SecretError::VaultUnavailable { .. })
                if replaceable =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        })
        .await
    }
}

/// 32 bytes aleatórios em base64url: serve de `state` e de `code_verifier` (43 caracteres).
fn random_token() -> Result<SecretValue, OAuthError> {
    let mut bytes = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| OAuthError::Internal)?;
    Ok(SecretValue::new(URL_SAFE_NO_PAD.encode(bytes)))
}
