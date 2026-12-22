use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use myhttp_oauth::{
    CallbackError, CallbackOptions, CancellationToken, ClientAuth, Flow, OAuthConfig, OAuthError,
    OAuthSession, PendingAuthorization, TokenMetadata, TokenState,
};
use myhttp_secrets::{
    MapEnv, MemorySecretStore, SecretError, SecretRef, SecretResolver, SecretStore, SecretValue,
    UnavailableStore, VaultStatus,
};
use myhttp_transport::{ErrorKind, TransportOptions};
use ring::digest::{SHA256, digest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

const SECRET: &str = "segredo do/cliente+1";
const NOW: u64 = 1_000_000;

#[derive(Clone)]
struct Received {
    path: String,
    authorization: Option<String>,
    form: HashMap<String, String>,
}

struct Reply {
    status: u16,
    body: String,
    delay: Duration,
}

fn reply(status: u16, body: impl Into<String>) -> Reply {
    Reply {
        status,
        body: body.into(),
        delay: Duration::ZERO,
    }
}

fn tokens(access: &str, refresh: Option<&str>, expires_in: u64) -> Reply {
    let mut body = serde_json::json!({
        "access_token": access,
        "token_type": "bearer",
        "expires_in": expires_in,
    });
    if let Some(refresh) = refresh {
        body["refresh_token"] = refresh.into();
    }
    reply(200, body.to_string())
}

/// Provedor falso: registra os pedidos e responde conforme a ordem deles.
struct Provider {
    addr: SocketAddr,
    received: Arc<Mutex<Vec<Received>>>,
}

impl Provider {
    async fn start(respond: impl Fn(usize, &Received) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&received);
        let respond = Arc::new(respond);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let log = Arc::clone(&log);
                let respond = Arc::clone(&respond);
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let log = Arc::clone(&log);
                        let respond = Arc::clone(&respond);
                        async move {
                            let path = request.uri().path().to_owned();
                            let authorization = request
                                .headers()
                                .get("authorization")
                                .map(|value| value.to_str().unwrap().to_owned());
                            let body = request.into_body().collect().await?.to_bytes();
                            let received = Received {
                                path,
                                authorization,
                                form: url::form_urlencoded::parse(&body).into_owned().collect(),
                            };
                            let index = {
                                let mut log = log.lock().unwrap();
                                log.push(received.clone());
                                log.len() - 1
                            };
                            let reply = respond(index, &received);
                            tokio::time::sleep(reply.delay).await;
                            let mut response = Response::builder().status(reply.status);
                            if (300..400).contains(&reply.status) {
                                response = response.header("location", "/outro");
                            }
                            Ok::<_, hyper::Error>(
                                response.body(Full::new(Bytes::from(reply.body))).unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Self { addr, received }
    }

    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://{}{path}", self.addr)).unwrap()
    }

    fn requests(&self) -> Vec<Received> {
        self.received.lock().unwrap().clone()
    }

    fn code_config(&self) -> OAuthConfig {
        OAuthConfig {
            flow: Flow::AuthorizationCode {
                authorization_url: self.url("/authorize?audience=api"),
            },
            token_url: self.url("/token"),
            client_id: "cliente".to_owned(),
            client_secret: None,
            client_auth: ClientAuth::Basic,
            scope: Some("ler escrever".to_owned()),
        }
    }

    fn credentials_config(&self) -> OAuthConfig {
        OAuthConfig {
            flow: Flow::ClientCredentials,
            client_secret: Some(SecretValue::new(SECRET)),
            ..self.code_config()
        }
    }
}

struct Harness {
    session: OAuthSession,
    resolver: Arc<SecretResolver>,
    time: Arc<AtomicU64>,
}

impl Harness {
    fn new(config: OAuthConfig) -> Self {
        Self::with_store(config, Box::new(MemorySecretStore::new()))
    }

    fn with_store(config: OAuthConfig, store: Box<dyn SecretStore>) -> Self {
        let resolver = Arc::new(SecretResolver::new(store, Box::new(MapEnv::default())));
        let time = Arc::new(AtomicU64::new(NOW));
        let clock = Arc::clone(&time);
        let session = OAuthSession::new(
            config,
            "api",
            Arc::clone(&resolver),
            TransportOptions::default(),
            TokenMetadata::default(),
            Arc::new(move || UNIX_EPOCH + Duration::from_secs(clock.load(Ordering::SeqCst))),
        )
        .unwrap();
        Self {
            session,
            resolver,
            time,
        }
    }

    fn advance(&self, seconds: u64) {
        self.time.fetch_add(seconds, Ordering::SeqCst);
    }

    async fn token(&self) -> Result<String, OAuthError> {
        self.session
            .access_token(&CancellationToken::new())
            .await
            .map(|token| token.expose().to_owned())
    }

    fn stored(&self, reference: Option<SecretRef>) -> String {
        self.resolver
            .resolve(&reference.expect("referência presente"))
            .unwrap()
            .expose()
            .to_owned()
    }

    async fn begin(&self) -> PendingAuthorization {
        self.session
            .begin_authorization(options(5000))
            .await
            .unwrap()
    }

    async fn finish(&self, pending: PendingAuthorization) -> Result<(), OAuthError> {
        self.session
            .finish_authorization(pending, &CancellationToken::new())
            .await
    }

    /// Autorização completa com um navegador que volta com `codigo-1`.
    async fn authorize(&self) -> Result<(), OAuthError> {
        let pending = self.begin().await;
        let target = callback(&pending, "code=codigo-1");
        let (result, page) = tokio::join!(self.finish(pending), visit(&target));
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        result
    }
}

fn options(timeout_ms: u64) -> CallbackOptions {
    CallbackOptions {
        timeout: Duration::from_millis(timeout_ms),
        ..CallbackOptions::default()
    }
}

fn param(pending: &PendingAuthorization, name: &str) -> String {
    pending
        .authorization_url()
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .unwrap_or_else(|| panic!("parâmetro {name} ausente"))
}

fn callback(pending: &PendingAuthorization, query: &str) -> String {
    format!(
        "{}?state={}&{query}",
        pending.redirect_uri(),
        param(pending, "state")
    )
}

async fn visit(url: &str) -> String {
    let url = Url::parse(url).unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", url.port().unwrap()))
        .await
        .unwrap();
    let target = &url[url::Position::BeforePath..];
    stream
        .write_all(format!("GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut page = String::new();
    stream.read_to_string(&mut page).await.unwrap();
    page
}

fn assert_port_free(redirect_uri: &str) {
    let port = Url::parse(redirect_uri).unwrap().port().unwrap();
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("porta liberada");
}

fn failed_reason(state: TokenState) -> String {
    match state {
        TokenState::Failed { reason } => reason,
        other => panic!("estado inesperado: {other:?}"),
    }
}

#[tokio::test]
async fn authorization_code_com_pkce() {
    let provider = Provider::start(|_, _| tokens("acesso-1", Some("renovacao-1"), 3600)).await;
    let harness = Harness::new(provider.code_config());
    assert_eq!(harness.session.state(), TokenState::NoToken);
    assert!(matches!(
        harness.token().await,
        Err(OAuthError::NeedsAuthorization(_))
    ));

    let pending = harness.begin().await;
    assert_eq!(param(&pending, "audience"), "api");
    assert_eq!(param(&pending, "response_type"), "code");
    assert_eq!(param(&pending, "client_id"), "cliente");
    assert_eq!(param(&pending, "scope"), "ler escrever");
    assert_eq!(param(&pending, "code_challenge_method"), "S256");
    let challenge = param(&pending, "code_challenge");
    let redirect_uri = pending.redirect_uri().to_owned();
    assert!(redirect_uri.starts_with("http://127.0.0.1:"));
    assert_eq!(param(&pending, "redirect_uri"), redirect_uri);
    assert!(!format!("{pending:?}").contains(&param(&pending, "state")));

    let target = callback(&pending, "code=codigo-1");
    let (result, page) = tokio::join!(harness.finish(pending), visit(&target));
    result.unwrap();
    assert!(page.starts_with("HTTP/1.1 200"));
    assert!(!page.contains("codigo-1"));
    assert_port_free(&redirect_uri);

    let request = &provider.requests()[0];
    assert_eq!(request.authorization, None);
    assert_eq!(request.form["grant_type"], "authorization_code");
    assert_eq!(request.form["code"], "codigo-1");
    assert_eq!(request.form["client_id"], "cliente");
    assert_eq!(request.form["redirect_uri"], redirect_uri);
    let verifier = &request.form["code_verifier"];
    assert_eq!(verifier.len(), 43);
    assert_eq!(
        URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes())),
        challenge
    );

    let metadata = harness.session.metadata();
    assert_eq!(metadata.token_type.as_deref(), Some("Bearer"));
    assert_eq!(metadata.scope.as_deref(), Some("ler escrever"));
    assert_eq!(metadata.expires_at, Some(NOW + 3600));
    assert_eq!(harness.stored(metadata.access_token.clone()), "acesso-1");
    assert_eq!(
        harness.stored(metadata.refresh_token.clone()),
        "renovacao-1"
    );
    let serialized = serde_json::to_string(&metadata).unwrap();
    for text in [&serialized, &format!("{:?}", harness.session)] {
        assert!(!text.contains("acesso-1") && !text.contains("renovacao-1"));
    }
    assert_eq!(
        serde_json::from_str::<TokenMetadata>(&serialized).unwrap(),
        metadata
    );
    assert_eq!(harness.token().await.unwrap(), "acesso-1");
    assert_eq!(provider.requests().len(), 1);
}

#[tokio::test]
async fn client_credentials_basic_e_post() {
    let provider = Provider::start(|index, _| tokens(&format!("acesso-{index}"), None, 3600)).await;

    let basic = Harness::new(provider.credentials_config());
    assert_eq!(basic.token().await.unwrap(), "acesso-0");
    let post = Harness::new(OAuthConfig {
        client_auth: ClientAuth::Post,
        ..provider.credentials_config()
    });
    assert_eq!(post.token().await.unwrap(), "acesso-1");

    let requests = provider.requests();
    let expected = STANDARD.encode("cliente:segredo+do%2Fcliente%2B1");
    assert_eq!(requests[0].authorization, Some(format!("Basic {expected}")));
    assert_eq!(requests[0].form["grant_type"], "client_credentials");
    assert_eq!(requests[0].form["scope"], "ler escrever");
    assert!(!requests[0].form.contains_key("client_secret"));
    assert_eq!(requests[1].authorization, None);
    assert_eq!(requests[1].form["client_id"], "cliente");
    assert_eq!(requests[1].form["client_secret"], SECRET);

    // Vencido o token, um novo pedido substitui o anterior.
    basic.advance(3600);
    assert_eq!(basic.token().await.unwrap(), "acesso-2");
    assert_eq!(
        provider.requests()[2].form["grant_type"],
        "client_credentials"
    );
}

#[tokio::test]
async fn renova_antes_de_vencer_e_mantem_o_refresh() {
    let provider = Provider::start(|index, _| match index {
        0 => tokens("acesso-1", Some("renovacao-1"), 100),
        1 => tokens("acesso-2", None, 100),
        _ => tokens("acesso-3", Some("renovacao-2"), 100),
    })
    .await;
    let harness = Harness::new(provider.code_config());
    harness.authorize().await.unwrap();

    harness.advance(69);
    assert_eq!(harness.token().await.unwrap(), "acesso-1");
    harness.advance(1);
    assert_eq!(harness.token().await.unwrap(), "acesso-2");
    let request = &provider.requests()[1];
    assert_eq!(request.form["grant_type"], "refresh_token");
    assert_eq!(request.form["refresh_token"], "renovacao-1");
    let metadata = harness.session.metadata();
    assert_eq!(harness.stored(metadata.refresh_token), "renovacao-1");
    assert_eq!(metadata.scope.as_deref(), Some("ler escrever"));

    harness.advance(100);
    assert_eq!(
        harness.session.state(),
        TokenState::Expired {
            expires_at: NOW + 170
        }
    );
    assert_eq!(harness.token().await.unwrap(), "acesso-3");
    assert_eq!(
        harness.stored(harness.session.metadata().refresh_token),
        "renovacao-2"
    );
    assert_eq!(
        harness.session.state(),
        TokenState::Valid {
            expires_at: Some(NOW + 270)
        }
    );
}

#[tokio::test]
async fn renew_pede_outro_token_com_o_atual_ainda_valido() {
    let provider = Provider::start(|index, _| match index {
        0 => tokens("acesso-1", Some("renovacao-1"), 3600),
        1 => tokens("acesso-2", None, 3600),
        _ => tokens("acesso-3", None, 3600),
    })
    .await;
    let cancel = CancellationToken::new();
    let harness = Harness::new(provider.code_config());
    harness.authorize().await.unwrap();

    let renewed = harness.session.renew(&cancel).await.unwrap();
    assert_eq!(renewed.expose(), "acesso-2");
    assert_eq!(provider.requests()[1].form["grant_type"], "refresh_token");

    let credentials = Harness::new(provider.credentials_config());
    assert_eq!(credentials.token().await.unwrap(), "acesso-3");
    credentials.session.renew(&cancel).await.unwrap();
    assert_eq!(provider.requests().len(), 4);
}

#[tokio::test]
async fn renew_sem_refresh_pede_o_navegador_e_mantem_o_token() {
    let provider = Provider::start(|_, _| tokens("acesso-1", None, 3600)).await;
    let harness = Harness::new(provider.code_config());
    harness.authorize().await.unwrap();

    let error = harness.session.renew(&CancellationToken::new()).await;
    assert!(matches!(error, Err(OAuthError::NeedsAuthorization(_))));
    assert_eq!(harness.token().await.unwrap(), "acesso-1");
    assert_eq!(provider.requests().len(), 1);
}

#[tokio::test]
async fn settled_espera_a_renovacao_cujo_chamador_desistiu() {
    let provider = Provider::start(|_, _| Reply {
        delay: Duration::from_millis(150),
        ..tokens("acesso-1", None, 3600)
    })
    .await;
    let harness = Harness::new(provider.credentials_config());
    let cancel = CancellationToken::new();
    let (result, ()) = tokio::join!(harness.session.renew(&cancel), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });
    assert_eq!(result.unwrap_err(), OAuthError::Cancelled);
    assert_eq!(harness.session.metadata().access_token, None);
    harness.session.settled().await;
    assert_eq!(
        harness.stored(harness.session.metadata().access_token),
        "acesso-1"
    );
}

#[tokio::test]
async fn chamadas_simultaneas_fazem_uma_renovacao() {
    // Validade menor que a margem: quem esperou não pode renovar de novo.
    let provider = Provider::start(|_, _| Reply {
        delay: Duration::from_millis(100),
        ..tokens("acesso-1", None, 10)
    })
    .await;
    let harness = Harness::new(provider.credentials_config());
    let (first, second, state) = tokio::join!(harness.token(), harness.token(), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        harness.session.state()
    });
    assert_eq!(first.unwrap(), "acesso-1");
    assert_eq!(second.unwrap(), "acesso-1");
    assert_eq!(state, TokenState::Refreshing);
    assert_eq!(provider.requests().len(), 1);
}

#[tokio::test]
async fn chamadas_simultaneas_compartilham_a_falha() {
    let provider = Provider::start(|_, _| Reply {
        delay: Duration::from_millis(100),
        ..reply(503, "fora do ar")
    })
    .await;
    let harness = Harness::new(provider.credentials_config());
    let (first, second) = tokio::join!(harness.token(), harness.token());
    assert_eq!(first, second);
    assert!(matches!(first, Err(OAuthError::InvalidResponse(_))));
    assert_eq!(provider.requests().len(), 1);
    assert!(failed_reason(harness.session.state()).contains("503"));
}

#[tokio::test]
async fn cancelar_a_espera_nao_perde_o_refresh_rotacionado() {
    let provider = Provider::start(|index, _| match index {
        0 => tokens("acesso-1", Some("renovacao-1"), 10),
        _ => Reply {
            delay: Duration::from_millis(150),
            ..tokens("acesso-2", Some("renovacao-2"), 3600)
        },
    })
    .await;
    let harness = Harness::new(provider.code_config());
    harness.authorize().await.unwrap();

    let cancel = CancellationToken::new();
    let (result, ()) = tokio::join!(harness.session.access_token(&cancel), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });
    assert_eq!(result.unwrap_err(), OAuthError::Cancelled);
    assert_eq!(harness.token().await.unwrap(), "acesso-2");
    assert_eq!(
        harness.stored(harness.session.metadata().refresh_token),
        "renovacao-2"
    );
    assert_eq!(provider.requests().len(), 2);
}

#[tokio::test]
async fn invalid_grant_pede_nova_autorizacao() {
    let provider = Provider::start(|index, _| match index {
        1 => reply(
            400,
            r#"{"error":"invalid_grant","error_description":"revogado: renovacao-1"}"#,
        ),
        _ => tokens("acesso-1", Some("renovacao-1"), 100),
    })
    .await;
    let harness = Harness::new(provider.code_config());
    harness.authorize().await.unwrap();
    harness.advance(200);

    let (first, second) = tokio::join!(harness.token(), harness.token());
    for result in [first, second, harness.token().await] {
        let error = result.unwrap_err();
        assert!(matches!(error, OAuthError::NeedsAuthorization(_)));
        assert!(error.to_string().contains("invalid_grant"));
        assert!(!error.to_string().contains("renovacao-1"));
    }
    assert_eq!(provider.requests().len(), 2);
    assert!(matches!(
        harness.session.state(),
        TokenState::NeedsAuthorization { reason } if reason.contains("[REDACTED]")
    ));
    assert_eq!(harness.session.metadata().refresh_token, None);

    // Uma tentativa malsucedida não apaga a exigência de autorizar de novo.
    let pending = harness.begin().await;
    let target = callback(&pending, "error=access_denied");
    let (result, _) = tokio::join!(harness.finish(pending), visit(&target));
    result.unwrap_err();
    assert!(matches!(
        harness.session.state(),
        TokenState::NeedsAuthorization { reason } if reason.contains("access_denied")
    ));

    harness.authorize().await.unwrap();
    assert!(matches!(harness.session.state(), TokenState::Valid { .. }));
}

#[tokio::test]
async fn nova_autorizacao_sem_refresh_descarta_o_anterior() {
    let provider = Provider::start(|index, _| match index {
        0 => tokens("acesso-1", Some("renovacao-1"), 100),
        _ => tokens("acesso-2", None, 10),
    })
    .await;
    let harness = Harness::new(provider.code_config());
    harness.authorize().await.unwrap();
    harness.authorize().await.unwrap();
    assert_eq!(harness.session.metadata().refresh_token, None);
    // Sem como renovar, o token vale até vencer de fato.
    assert_eq!(harness.token().await.unwrap(), "acesso-2");
    harness.advance(10);
    assert!(matches!(
        harness.token().await,
        Err(OAuthError::NeedsAuthorization(_))
    ));
}

#[tokio::test]
async fn retornos_invalidos_tem_erro_proprio() {
    let provider = Provider::start(|_, _| tokens("acesso-1", None, 100)).await;
    let harness = Harness::new(OAuthConfig {
        client_secret: Some(SecretValue::new(SECRET)),
        ..provider.code_config()
    });

    for (query, expected) in [
        ("", CallbackError::MissingCode),
        ("code=", CallbackError::MissingCode),
        ("code=a&code=b", CallbackError::DuplicateParameter),
        ("state=outro&code=a", CallbackError::DuplicateParameter),
    ] {
        let pending = harness.begin().await;
        let target = callback(&pending, query);
        let (result, page) = tokio::join!(harness.finish(pending), visit(&target));
        assert_eq!(result.unwrap_err(), OAuthError::Callback(expected));
        assert!(page.starts_with("HTTP/1.1 400"));
    }

    for query in ["state=errado&code=a", "code=a", "state=errado&error=x"] {
        let pending = harness.begin().await;
        let redirect_uri = pending.redirect_uri().to_owned();
        let target = format!("{redirect_uri}?{query}");
        let (result, _) = tokio::join!(harness.finish(pending), visit(&target));
        assert_eq!(
            result.unwrap_err(),
            OAuthError::Callback(CallbackError::StateMismatch)
        );
        assert_port_free(&redirect_uri);
    }

    let pending = harness.begin().await;
    let long = "x".repeat(2000);
    let target = callback(
        &pending,
        &format!(
            "error=access_denied&code=codigo-9&error_description=codigo-9+segredo+do%2Fcliente%2B1+{long}"
        ),
    );
    let (result, page) = tokio::join!(harness.finish(pending), visit(&target));
    let error = result.unwrap_err();
    assert!(matches!(
        &error,
        OAuthError::Callback(CallbackError::Provider(details))
            if details.error == "access_denied"
    ));
    let message = error.to_string();
    assert!(message.len() < 500);
    assert!(!message.contains("codigo-9") && !message.contains(SECRET));
    assert!(!page.contains("access_denied"));
    assert!(failed_reason(harness.session.state()).contains("access_denied"));
    assert!(provider.requests().is_empty());
}

#[tokio::test]
async fn conexoes_estranhas_nao_derrubam_a_espera() {
    let provider = Provider::start(|_, _| tokens("acesso-1", None, 100)).await;
    let harness = Harness::new(provider.code_config());
    let pending = harness.begin().await;
    let redirect = Url::parse(pending.redirect_uri()).unwrap();
    let port = redirect.port().unwrap();
    let target = callback(&pending, "code=codigo-1");

    let browser = async {
        // Conexão especulativa, que fica aberta sem enviar nada.
        let _silent = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let favicon = visit(redirect.join("/favicon.ico").unwrap().as_str()).await;
        assert!(favicon.starts_with("HTTP/1.1 404"));
        for garbage in [
            "lixo\r\n\r\n",
            "POST /callback HTTP/1.1\r\n\r\n",
            "GET http://x/ HTTP/1.1\r\n\r\n",
        ] {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            stream.write_all(garbage.as_bytes()).await.unwrap();
            let mut page = String::new();
            let _ = stream.read_to_string(&mut page).await;
            assert!(!page.starts_with("HTTP/1.1 200"));
        }
        visit(&target).await
    };
    let (result, page) = tokio::join!(harness.finish(pending), browser);
    result.unwrap();
    assert!(page.starts_with("HTTP/1.1 200"));
}

#[tokio::test]
async fn tempo_limite_e_cancelamento_liberam_a_porta() {
    let provider = Provider::start(|_, _| tokens("acesso-1", None, 100)).await;
    let harness = Harness::new(provider.code_config());

    let pending = harness
        .session
        .begin_authorization(options(100))
        .await
        .unwrap();
    let redirect_uri = pending.redirect_uri().to_owned();
    let favicon = Url::parse(&redirect_uri)
        .unwrap()
        .join("/favicon.ico")
        .unwrap();
    let (result, _) = tokio::join!(harness.finish(pending), visit(favicon.as_str()));
    assert_eq!(
        result.unwrap_err(),
        OAuthError::Callback(CallbackError::TimedOut { unknown_paths: 1 })
    );
    assert_port_free(&redirect_uri);

    // Porta configurada, reaproveitada depois do tempo limite.
    let port = Url::parse(&redirect_uri).unwrap().port().unwrap();
    let pending = harness
        .session
        .begin_authorization(CallbackOptions {
            port,
            path: "/retorno".to_owned(),
            ..options(5000)
        })
        .await
        .unwrap();
    assert_eq!(
        pending.redirect_uri(),
        format!("http://127.0.0.1:{port}/retorno")
    );
    let busy = harness
        .session
        .begin_authorization(CallbackOptions {
            port,
            ..options(5000)
        })
        .await;
    assert_eq!(
        busy.unwrap_err(),
        OAuthError::Callback(CallbackError::Bind { port })
    );
    let cancel = CancellationToken::new();
    let (result, ()) = tokio::join!(
        harness.session.finish_authorization(pending, &cancel),
        async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            cancel.cancel();
        }
    );
    assert_eq!(result.unwrap_err(), OAuthError::Cancelled);
    assert_port_free(&redirect_uri);
}

#[tokio::test]
async fn cancelamento_durante_a_troca_do_codigo() {
    let provider = Provider::start(|_, _| Reply {
        delay: Duration::from_millis(300),
        ..tokens("acesso-1", None, 100)
    })
    .await;
    let harness = Harness::new(provider.code_config());
    let pending = harness.begin().await;
    let target = callback(&pending, "code=codigo-1");
    let cancel = CancellationToken::new();
    let (result, _, ()) = tokio::join!(
        harness.session.finish_authorization(pending, &cancel),
        visit(&target),
        async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        }
    );
    assert_eq!(result.unwrap_err(), OAuthError::Cancelled);
    assert_eq!(harness.session.state(), TokenState::NoToken);
}

#[tokio::test]
async fn enderecos_e_configuracao_recusados() {
    let provider = Provider::start(|_, _| tokens("acesso-1", None, 100)).await;
    let build = |config: OAuthConfig, id: &str| {
        let resolver = SecretResolver::new(
            Box::new(MemorySecretStore::new()),
            Box::new(MapEnv::default()),
        );
        OAuthSession::new(
            config,
            id,
            Arc::new(resolver),
            TransportOptions::default(),
            TokenMetadata::default(),
            Arc::new(|| UNIX_EPOCH),
        )
    };
    let url = |text: &str| Url::parse(text).unwrap();

    for address in [
        "http://provedor.exemplo/token",
        "http://127.0.0.1.exemplo.com/token",
        "http://localhost.exemplo.com/token",
        "https://usuario:senha@provedor.exemplo/token",
        "ftp://127.0.0.1/token",
    ] {
        let token = OAuthConfig {
            token_url: url(address),
            ..provider.code_config()
        };
        assert!(!format!("{token:?}").contains("senha"));
        assert!(matches!(build(token, "api"), Err(OAuthError::Config(_))));
        let authorization = OAuthConfig {
            flow: Flow::AuthorizationCode {
                authorization_url: url(address),
            },
            ..provider.code_config()
        };
        assert!(matches!(
            build(authorization, "api"),
            Err(OAuthError::Config(_))
        ));
    }
    for address in [
        "https://provedor.exemplo/token",
        "http://[::1]:9/token",
        "http://localhost/t",
    ] {
        let config = OAuthConfig {
            token_url: url(address),
            ..provider.code_config()
        };
        build(config, "api").unwrap();
    }
    let public = OAuthConfig {
        client_secret: None,
        ..provider.credentials_config()
    };
    assert!(matches!(build(public, "api"), Err(OAuthError::Config(_))));
    for id in ["com espaço", &"a".repeat(121)] {
        assert!(matches!(
            build(provider.code_config(), id),
            Err(OAuthError::Config(_))
        ));
    }
}

#[tokio::test]
async fn respostas_invalidas_redirecionamento_e_tamanho() {
    let cases = [
        reply(200, "isto não é json"),
        reply(200, r#"{"token_type":"Bearer"}"#),
        reply(200, r#"{"access_token":"a b","token_type":"Bearer"}"#),
        reply(200, r#"{"access_token":"abc","token_type":"mac"}"#),
        reply(200, r#"{"access_token":"abc"}"#),
        reply(
            200,
            r#"{"access_token":"abc","token_type":"Bearer","expires_in":"logo"}"#,
        ),
        reply(500, "<html>segredo interno</html>"),
    ];
    let bodies: Vec<_> = cases
        .iter()
        .map(|case| (case.status, case.body.clone()))
        .collect();
    let provider = Provider::start(move |index, _| {
        let (status, body) = bodies[index].clone();
        reply(status, body)
    })
    .await;
    for _ in &cases {
        let harness = Harness::new(provider.credentials_config());
        let error = harness.token().await.unwrap_err();
        assert!(matches!(error, OAuthError::InvalidResponse(_)), "{error}");
        assert!(!error.to_string().contains("abc"));
        assert!(!error.to_string().contains("interno"));
        assert!(harness.session.metadata().access_token.is_none());
    }

    let provider = Provider::start(|_, _| reply(307, "")).await;
    let harness = Harness::new(provider.credentials_config());
    assert_eq!(harness.token().await, Err(OAuthError::Redirect(307)));
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(provider.requests()[0].path, "/token");

    let provider = Provider::start(|_, _| reply(200, "x".repeat(70 * 1024))).await;
    let harness = Harness::new(provider.credentials_config());
    assert!(matches!(
        harness.token().await,
        Err(OAuthError::Transport {
            kind: ErrorKind::BodyTooLarge,
            ..
        })
    ));
}

#[tokio::test]
async fn erros_do_provedor_e_debug_sem_segredos() {
    let provider = Provider::start(|_, request| {
        let echoed = format!(
            "{} {} {}",
            request.authorization.as_deref().unwrap_or(""),
            SECRET,
            "y".repeat(2000)
        );
        // Erro com status 200, como alguns provedores fazem.
        reply(
            200,
            serde_json::json!({"error": "invalid_client", "error_description": echoed}).to_string(),
        )
    })
    .await;
    let harness = Harness::new(provider.credentials_config());
    let error = harness.token().await.unwrap_err();
    let basic = STANDARD.encode("cliente:segredo+do%2Fcliente%2B1");
    for text in [
        error.to_string(),
        format!("{error:?}"),
        format!("{:?}", harness.session),
        format!("{:?}", provider.credentials_config()),
        failed_reason(harness.session.state()),
    ] {
        assert!(!text.contains(SECRET) && !text.contains(&basic), "{text}");
        assert!(text.len() < 1500);
    }
    assert!(error.to_string().contains("invalid_client"));
}

#[tokio::test]
async fn cofre_indisponivel_usa_a_sessao() {
    let provider = Provider::start(|index, _| match index {
        0 => tokens("acesso-1", Some("renovacao-1"), 10),
        _ => tokens("acesso-2", None, 3600),
    })
    .await;
    let harness = Harness::with_store(
        provider.code_config(),
        Box::new(UnavailableStore::unavailable("sem cofre")),
    );
    harness.authorize().await.unwrap();
    let metadata = harness.session.metadata();
    assert!(matches!(
        metadata.access_token,
        Some(SecretRef::Session { .. })
    ));
    assert!(matches!(
        metadata.refresh_token,
        Some(SecretRef::Session { .. })
    ));
    assert_eq!(harness.token().await.unwrap(), "acesso-2");
    assert_eq!(provider.requests()[1].form["refresh_token"], "renovacao-1");

    // Depois de reiniciar, a sessão está vazia: os metadados antigos não bastam.
    let resolver = SecretResolver::new(
        Box::new(MemorySecretStore::new()),
        Box::new(MapEnv::default()),
    );
    let restarted = OAuthSession::new(
        provider.code_config(),
        "api",
        Arc::new(resolver),
        TransportOptions::default(),
        harness.session.metadata(),
        Arc::new(|| UNIX_EPOCH),
    )
    .unwrap();
    assert!(matches!(
        restarted.access_token(&CancellationToken::new()).await,
        Err(OAuthError::NeedsAuthorization(_))
    ));
    assert_eq!(restarted.state(), TokenState::NoToken);
}

#[tokio::test]
async fn client_credentials_com_cofre_bloqueado_pede_outro_token() {
    let provider = Provider::start(|_, _| tokens("acesso-novo", None, 3600)).await;
    let resolver = Arc::new(SecretResolver::new(
        Box::new(UnavailableStore::locked()),
        Box::new(MapEnv::default()),
    ));
    let session = OAuthSession::new(
        provider.credentials_config(),
        "api",
        resolver,
        TransportOptions::default(),
        TokenMetadata {
            access_token: Some(SecretRef::keyring("api.access").unwrap()),
            expires_at: Some(NOW + 3600),
            ..TokenMetadata::default()
        },
        Arc::new(|| UNIX_EPOCH + Duration::from_secs(NOW)),
    )
    .unwrap();
    for _ in 0..2 {
        let token = session
            .access_token(&CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(token.expose(), "acesso-novo");
    }
    assert_eq!(provider.requests().len(), 1);
    assert!(matches!(
        session.metadata().access_token,
        Some(SecretRef::Session { .. })
    ));
}

#[tokio::test]
async fn nova_autorizacao_falha_sem_invalidar_o_token_atual() {
    let provider = Provider::start(|_, _| tokens("acesso-1", None, 100)).await;
    let harness = Harness::new(provider.code_config());
    harness.authorize().await.unwrap();

    let pending = harness.begin().await;
    let target = callback(&pending, "error=access_denied");
    let (result, _) = tokio::join!(harness.finish(pending), visit(&target));
    result.unwrap_err();
    assert_eq!(
        harness.session.state(),
        TokenState::Valid {
            expires_at: Some(NOW + 100)
        }
    );
    let failure = harness.session.metadata().last_failure.unwrap();
    assert!(failure.message.contains("access_denied"));
    assert_eq!(harness.token().await.unwrap(), "acesso-1");

    harness.advance(100);
    assert!(failed_reason(harness.session.state()).contains("access_denied"));
}

#[tokio::test]
async fn metadados_com_referencias_de_outra_sessao_sao_recusados() {
    let provider = Provider::start(|_, _| tokens("acesso-1", None, 100)).await;
    let restore = |access_token: Option<SecretRef>, refresh_token: Option<SecretRef>| {
        let resolver = SecretResolver::new(
            Box::new(MemorySecretStore::new()),
            Box::new(MapEnv::default()),
        );
        OAuthSession::new(
            provider.code_config(),
            "api",
            Arc::new(resolver),
            TransportOptions::default(),
            TokenMetadata {
                access_token,
                refresh_token,
                ..TokenMetadata::default()
            },
            Arc::new(|| UNIX_EPOCH),
        )
    };
    let keyring = |id: &str| Some(SecretRef::keyring(id).unwrap());
    let session = |id: &str| Some(SecretRef::session(id).unwrap());

    restore(keyring("api.access"), keyring("api.refresh")).unwrap();
    restore(session("api.access"), session("api.refresh")).unwrap();
    for (access, refresh) in [
        (keyring("outra.access"), None),
        (session("outra.access"), None),
        (None, keyring("outra.refresh")),
        (None, session("outra.refresh")),
        (keyring("api.refresh"), None),
        (None, keyring("api.access")),
        (Some(SecretRef::env("TOKEN").unwrap()), None),
        (None, Some(SecretRef::env("TOKEN").unwrap())),
    ] {
        let error = restore(access, refresh).unwrap_err();
        assert!(
            matches!(&error, OAuthError::Config(message) if message.contains("não é desta sessão")),
            "{error}"
        );
    }
}

#[tokio::test]
async fn autorizacao_so_e_concluida_pela_sessao_que_a_iniciou() {
    let first = Provider::start(|_, _| tokens("acesso-1", None, 100)).await;
    let second = Provider::start(|_, _| tokens("acesso-2", None, 100)).await;
    // As duas usam o mesmo `id`: o vínculo é com a sessão, não com o nome.
    let owner = Harness::new(first.code_config());
    let other = Harness::new(second.code_config());

    let pending = owner.begin().await;
    let redirect_uri = pending.redirect_uri().to_owned();
    assert!(matches!(
        other.finish(pending).await,
        Err(OAuthError::Config(_))
    ));
    assert_port_free(&redirect_uri);
    assert_eq!(other.session.metadata(), TokenMetadata::default());
    assert!(first.requests().is_empty() && second.requests().is_empty());

    let pending = owner.begin().await;
    let target = callback(&pending, "code=codigo-1");
    let clone = owner.session.clone();
    let cancel = CancellationToken::new();
    let (result, _) = tokio::join!(clone.finish_authorization(pending, &cancel), visit(&target));
    result.unwrap();
    assert_eq!(first.requests().len(), 1);
}

/// Cofre em memória que o teste bloqueia e desbloqueia.
struct LockableStore {
    open: MemorySecretStore,
    closed: UnavailableStore,
    locked: Arc<AtomicBool>,
}

impl LockableStore {
    fn current(&self) -> &dyn SecretStore {
        if self.locked.load(Ordering::SeqCst) {
            &self.closed
        } else {
            &self.open
        }
    }
}

impl SecretStore for LockableStore {
    fn status(&self) -> VaultStatus {
        self.current().status()
    }

    fn get(&self, id: &str) -> Result<Option<SecretValue>, SecretError> {
        self.current().get(id)
    }

    fn set(&self, id: &str, label: &str, value: &SecretValue) -> Result<(), SecretError> {
        self.current().set(id, label, value)
    }

    fn delete(&self, id: &str) -> Result<(), SecretError> {
        self.current().delete(id)
    }
}

fn lockable(config: OAuthConfig) -> (Harness, Arc<AtomicBool>) {
    let locked = Arc::new(AtomicBool::new(false));
    let store = LockableStore {
        open: MemorySecretStore::new(),
        closed: UnavailableStore::locked(),
        locked: Arc::clone(&locked),
    };
    (Harness::with_store(config, Box::new(store)), locked)
}

#[tokio::test]
async fn gravar_no_cofre_atualiza_a_copia_em_memoria() {
    let provider = Provider::start(|index, _| {
        tokens(
            &format!("acesso-{index}"),
            Some(&format!("renovacao-{index}")),
            100,
        )
    })
    .await;
    let (harness, locked) = lockable(provider.code_config());

    locked.store(true, Ordering::SeqCst);
    harness.authorize().await.unwrap();
    locked.store(false, Ordering::SeqCst);
    harness.authorize().await.unwrap();
    let metadata = harness.session.metadata();
    assert!(matches!(
        metadata.access_token,
        Some(SecretRef::Keyring { .. })
    ));

    locked.store(true, Ordering::SeqCst);
    assert_eq!(harness.token().await.unwrap(), "acesso-1");
    assert_eq!(harness.stored(metadata.refresh_token), "renovacao-1");

    // Sem cópia anterior, gravar no cofre não cria uma.
    let (harness, locked) = lockable(provider.code_config());
    harness.authorize().await.unwrap();
    locked.store(true, Ordering::SeqCst);
    assert!(matches!(harness.token().await, Err(OAuthError::Vault(_))));
}

/// Imita o cofre do Linux, que roda um runtime próprio dentro de cada operação.
struct BlockingStore {
    inner: MemorySecretStore,
    runtime: &'static tokio::runtime::Runtime,
}

impl SecretStore for BlockingStore {
    fn status(&self) -> VaultStatus {
        self.inner.status()
    }

    fn get(&self, id: &str) -> Result<Option<SecretValue>, SecretError> {
        self.runtime.block_on(async { self.inner.get(id) })
    }

    fn set(&self, id: &str, label: &str, value: &SecretValue) -> Result<(), SecretError> {
        self.runtime
            .block_on(async { self.inner.set(id, label, value) })
    }

    fn delete(&self, id: &str) -> Result<(), SecretError> {
        self.inner.delete(id)
    }
}

#[tokio::test]
async fn cofre_bloqueante_nao_derruba_o_runtime() {
    let provider = Provider::start(|_, _| tokens("acesso-1", None, 3600)).await;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let store = BlockingStore {
        inner: MemorySecretStore::new(),
        runtime: Box::leak(Box::new(runtime)),
    };
    let harness = Harness::with_store(provider.credentials_config(), Box::new(store));
    assert_eq!(harness.token().await.unwrap(), "acesso-1");
    assert_eq!(harness.token().await.unwrap(), "acesso-1");
    assert_eq!(provider.requests().len(), 1);
}
