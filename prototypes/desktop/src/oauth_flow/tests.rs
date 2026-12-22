//! O caminho da janela sem a janela: provedor local, cofre em memória e arquivo temporário.

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

use myhttp_oauth::{CallbackError, ClientAuth};
use myhttp_secrets::{
    MapEnv, MemorySecretStore, SecretError, SecretStore, UnavailableStore, VaultStatus,
};
use url::Url;

use super::*;
use crate::store::{Edit, FlowKind, Screen, Store, form_from_request, new_id, new_request};

const SECRET: &str = "segredo-do-cliente";
const NOW: u64 = 1_000_000;

/// Provedor falso: guarda os pedidos e responde conforme a ordem deles.
struct Provider {
    base: String,
    requests: Arc<Mutex<Vec<String>>>,
}

fn read_request(stream: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        let text = String::from_utf8_lossy(&request);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if body.len() >= length {
                return text.into_owned();
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return text.into_owned(),
            Ok(read) => request.extend_from_slice(&chunk[..read]),
        }
    }
}

impl Provider {
    fn start(respond: impl Fn(usize) -> (u16, String) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let request = read_request(&mut stream);
                let index = {
                    let mut log = log.lock().unwrap();
                    log.push(request);
                    log.len() - 1
                };
                let (status, body) = respond(index);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self { base, requests }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn profile(&self, flow: FlowKind) -> Profile {
        Profile {
            flow,
            authorization_url: format!("{}/authorize", self.base),
            token_url: format!("{}/token", self.base),
            client_id: "cliente".into(),
            scope: "ler".into(),
            ..Profile::new()
        }
    }
}

fn tokens(access: &str, refresh: Option<&str>) -> (u16, String) {
    let mut body = serde_json::json!({
        "access_token": access, "token_type": "Bearer", "expires_in": 3600,
    });
    if let Some(refresh) = refresh {
        body["refresh_token"] = refresh.into();
    }
    (200, body.to_string())
}

/// Cofre em memória que o teste bloqueia.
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

/// Arquivo do workspace num diretório próprio, cofre falso e relógio que o teste adianta.
struct Harness {
    directory: PathBuf,
    store: Store,
    vault: Arc<SecretResolver>,
    locked: Arc<AtomicBool>,
    time: Arc<AtomicU64>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

impl Harness {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "myhttp-oauth-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let locked = Arc::new(AtomicBool::new(false));
        let store = LockableStore {
            open: MemorySecretStore::new(),
            closed: UnavailableStore::locked(),
            locked: Arc::clone(&locked),
        };
        Self {
            store: Store::open(Some(directory.join("desktop.json"))),
            vault: Arc::new(SecretResolver::new(
                Box::new(store),
                Box::new(MapEnv::default()),
            )),
            directory,
            locked,
            time: Arc::new(AtomicU64::new(NOW)),
        }
    }

    fn file(&self) -> String {
        fs::read_to_string(self.directory.join("desktop.json")).unwrap()
    }

    /// Salva como o botão da tela e devolve a configuração relida do arquivo.
    fn save(&mut self, profile: Profile, secret: SecretChange) -> Result<Profile, String> {
        let previous = self.saved(&profile.id);
        let id = profile.id.clone();
        let next = commit(previous.as_ref(), profile, secret, &self.vault)?;
        self.store.save_oauth_profile(&next)?;
        Ok(self.saved(&id).unwrap())
    }

    fn saved(&self, id: &str) -> Option<Profile> {
        let profiles = self.store.oauth_profiles().unwrap();
        profiles.into_iter().find(|profile| profile.id == id)
    }

    fn session(&self, profile: &Profile) -> OAuthSession {
        let time = Arc::clone(&self.time);
        let clock: Clock =
            Arc::new(move || UNIX_EPOCH + Duration::from_secs(time.load(Ordering::SeqCst)));
        open(profile, Arc::clone(&self.vault), clock).unwrap()
    }

    fn store_result(&mut self, profile: &mut Profile, finished: Finished) -> Option<OAuthError> {
        profile.metadata = finished.metadata;
        self.store.save_oauth_profile(profile).unwrap();
        *profile = self.saved(&profile.id).unwrap();
        finished.error
    }

    fn renew(&mut self, profile: &mut Profile) -> Option<OAuthError> {
        let session = self.session(profile);
        let finished = wait(renew(session, CancellationToken::new()));
        self.store_result(profile, finished)
    }

    /// Autorização em que o navegador volta com a query dada; `{state}` é o da URL.
    fn authorize(&mut self, profile: &mut Profile, query: &str) -> Option<OAuthError> {
        let session = self.session(profile);
        let (session, pending) = wait(begin(session, profile.port, profile.path.clone())).unwrap();
        let url = pending.authorization_url().clone();
        let state = url
            .query_pairs()
            .find(|(name, _)| name == "state")
            .unwrap()
            .1
            .into_owned();
        let redirect = Url::parse(pending.redirect_uri()).unwrap();
        let receiver = runtime()
            .unwrap()
            .spawn(finish(session, pending, CancellationToken::new()));
        visit(&redirect, &query.replace("{state}", &state));
        let finished = receiver.blocking_recv().unwrap();
        self.store_result(profile, finished)
    }

    /// O cabeçalho `Authorization` de uma requisição que usa a referência da configuração.
    fn authorization(&self, profile: &Profile) -> Result<String, String> {
        let mut request = new_request();
        request.url = "http://localhost/api".into();
        request.auth_type = myhttp_core::AuthType::Bearer;
        request.auth_value = profile.token_reference();
        let edit = Edit {
            draft_id: "d1".into(),
            slot: None,
            request_id: new_id(),
            collection_id: None,
            form: form_from_request(&request),
            base: Some(request),
        };
        let prepared = self
            .store
            .outgoing(&edit, &Screen::default())
            .map_err(|error| error.detail)?
            .prepare(|reference| self.vault.resolve(reference))
            .map_err(|error| error.detail)?;
        let value = &prepared.request.headers[0].1;
        assert!(value.is_sensitive());
        Ok(value.to_str().unwrap().to_owned())
    }

    fn diagnosis(&self, profile: &Profile) -> String {
        diagnosis(&profile.metadata, self.time.load(Ordering::SeqCst), true).join("\n")
    }
}

fn wait<T: Send + 'static>(task: impl Future<Output = T> + Send + 'static) -> T {
    runtime().unwrap().spawn(task).blocking_recv().unwrap()
}

fn visit(redirect: &Url, query: &str) {
    let mut stream = TcpStream::connect(("127.0.0.1", redirect.port().unwrap())).unwrap();
    write!(
        stream,
        "GET {}?{query} HTTP/1.1\r\nHost: localhost\r\n\r\n",
        redirect.path()
    )
    .unwrap();
    let mut page = String::new();
    let _ = stream.read_to_string(&mut page);
}

#[test]
fn client_credentials_leva_o_token_do_cofre_ate_a_requisicao() {
    let provider = Provider::start(|index| tokens(&format!("acesso-{index}"), None));
    let mut harness = Harness::new();
    let mut profile = harness
        .save(
            provider.profile(FlowKind::ClientCredentials),
            SecretChange::Set(SecretValue::new(SECRET)),
        )
        .unwrap();
    assert!(harness.diagnosis(&profile).contains("sem token"));

    assert_eq!(harness.renew(&mut profile), None);
    assert!(provider.requests()[0].contains("grant_type=client_credentials"));
    assert_eq!(harness.authorization(&profile).unwrap(), "Bearer acesso-0");
    assert!(harness.diagnosis(&profile).contains("válido até"));

    // "Renovar" pede outro mesmo com o atual valendo.
    assert_eq!(harness.renew(&mut profile), None);
    assert_eq!(harness.authorization(&profile).unwrap(), "Bearer acesso-1");

    let file = harness.file();
    assert!(
        !file.contains(SECRET) && !file.contains("acesso-"),
        "{file}"
    );
    assert!(file.contains("myhttp-secret://keyring/"));
}

#[test]
fn authorization_code_renova_e_mostra_vencimento_e_falha() {
    let provider = Provider::start(|index| match index {
        0 => tokens("acesso-1", Some("renovacao-1")),
        1 => tokens("acesso-2", None),
        _ => (503, "fora do ar".into()),
    });
    let mut harness = Harness::new();
    let mut profile = harness
        .save(
            provider.profile(FlowKind::AuthorizationCode),
            SecretChange::Keep,
        )
        .unwrap();

    assert_eq!(
        harness.authorize(&mut profile, "state={state}&code=codigo-1"),
        None
    );
    assert!(provider.requests()[0].contains("code_verifier="));
    assert_eq!(harness.authorization(&profile).unwrap(), "Bearer acesso-1");

    harness.time.fetch_add(3600, Ordering::SeqCst);
    assert!(harness.diagnosis(&profile).contains("vencido em"));
    assert_eq!(harness.renew(&mut profile), None);
    assert!(provider.requests()[1].contains("refresh_token=renovacao-1"));
    assert_eq!(harness.authorization(&profile).unwrap(), "Bearer acesso-2");

    // A falha aparece mesmo com o token atual ainda valendo.
    assert!(harness.renew(&mut profile).is_some());
    let diagnosis = harness.diagnosis(&profile);
    assert!(diagnosis.contains("válido até"), "{diagnosis}");
    assert!(
        diagnosis.contains("Última falha") && diagnosis.contains("503"),
        "{diagnosis}"
    );
    let file = harness.file();
    assert!(
        !file.contains("acesso-") && !file.contains("renovacao-"),
        "{file}"
    );
}

#[test]
fn retorno_invalido_nao_gera_token_e_aparece_no_estado() {
    let provider = Provider::start(|_| tokens("acesso-1", None));
    let mut harness = Harness::new();
    let mut profile = harness
        .save(
            provider.profile(FlowKind::AuthorizationCode),
            SecretChange::Keep,
        )
        .unwrap();

    assert_eq!(
        harness.authorize(&mut profile, "state=outro&code=codigo-1"),
        Some(OAuthError::Callback(CallbackError::StateMismatch))
    );
    assert!(provider.requests().is_empty());
    assert!(!profile.has_tokens());
    assert!(harness.diagnosis(&profile).contains("falhou"));
    assert!(harness.authorization(&profile).is_err());
}

#[test]
fn cancelar_a_autorizacao_fecha_o_retorno_local() {
    let provider = Provider::start(|_| tokens("acesso-1", None));
    let harness = Harness::new();
    let profile = provider.profile(FlowKind::AuthorizationCode);
    let session = harness.session(&profile);
    let (session, pending) = wait(begin(session, 0, profile.path.clone())).unwrap();
    let port = Url::parse(pending.redirect_uri()).unwrap().port().unwrap();
    let cancel = CancellationToken::new();
    let receiver = runtime()
        .unwrap()
        .spawn(finish(session, pending, cancel.clone()));
    cancel.cancel();
    let finished = receiver.blocking_recv().unwrap();
    assert_eq!(finished.error, Some(OAuthError::Cancelled));
    assert_eq!(finished.metadata, TokenMetadata::default());
    TcpListener::bind(("127.0.0.1", port)).expect("porta liberada");
}

#[test]
fn cancelar_a_renovacao_guarda_o_que_o_pedido_enviado_trouxer() {
    let provider = Provider::start(|_| {
        thread::sleep(Duration::from_millis(300));
        tokens("acesso-1", None)
    });
    let mut harness = Harness::new();
    let mut profile = harness
        .save(
            provider.profile(FlowKind::ClientCredentials),
            SecretChange::Set(SecretValue::new(SECRET)),
        )
        .unwrap();
    let cancel = CancellationToken::new();
    let receiver = runtime()
        .unwrap()
        .spawn(renew(harness.session(&profile), cancel.clone()));
    let limit = Instant::now() + Duration::from_secs(10);
    while provider.requests().is_empty() {
        assert!(Instant::now() < limit, "o pedido não chegou");
        thread::sleep(Duration::from_millis(5));
    }
    cancel.cancel();
    let finished = receiver.blocking_recv().unwrap();
    assert_eq!(
        harness.store_result(&mut profile, finished),
        Some(OAuthError::Cancelled)
    );
    assert_eq!(harness.authorization(&profile).unwrap(), "Bearer acesso-1");
}

#[test]
fn com_o_cofre_bloqueado_o_token_fica_na_memoria_que_o_envio_le() {
    let provider = Provider::start(|_| tokens("acesso-1", None));
    let mut harness = Harness::new();
    harness.locked.store(true, Ordering::SeqCst);
    let mut profile = harness
        .save(
            Profile {
                client_auth: ClientAuth::Post,
                ..provider.profile(FlowKind::ClientCredentials)
            },
            SecretChange::Set(SecretValue::new(SECRET)),
        )
        .unwrap();
    assert!(matches!(
        profile.client_secret,
        Some(SecretRef::Session { .. })
    ));
    assert_eq!(harness.renew(&mut profile), None);
    assert!(provider.requests()[0].contains(&format!("client_secret={SECRET}")));
    assert!(harness.diagnosis(&profile).contains("só na memória"));
    assert_eq!(harness.authorization(&profile).unwrap(), "Bearer acesso-1");
    assert!(!harness.file().contains(SECRET));

    // Os mesmos metadados depois de reabrir: o token não existe mais.
    let reopened = diagnosis(&profile.metadata, NOW, false).join("\n");
    assert!(
        reopened.contains("sem token") && !reopened.contains("válido"),
        "{reopened}"
    );
}

#[test]
fn referencia_de_token_alheia_no_arquivo_e_recusada() {
    let provider = Provider::start(|_| tokens("acesso-1", Some("renovacao-1")));
    let mut harness = Harness::new();
    let mut profile = harness
        .save(
            provider.profile(FlowKind::AuthorizationCode),
            SecretChange::Keep,
        )
        .unwrap();
    harness.authorize(&mut profile, "state={state}&code=codigo-1");
    let original = harness.file();
    let path = harness.directory.join("desktop.json");
    for (suffix, foreign) in [
        ("access", "myhttp-secret://keyring/alheio"),
        ("refresh", "myhttp-secret://session/outro.refresh"),
        ("access", "myhttp-secret://env/HOME"),
    ] {
        let own = format!("myhttp-secret://keyring/{}.{suffix}", profile.id);
        assert!(original.contains(&own));
        fs::write(&path, original.replace(&own, foreign)).unwrap();
        // `Esquecer` e a troca de provedor partem da lista: recusada, nada é apagado.
        assert!(Store::open(Some(path.clone())).oauth_profiles().is_err());
    }
}

#[test]
fn esquecer_apaga_os_tokens_e_com_o_cofre_bloqueado_mantem_tudo() {
    let provider = Provider::start(|_| tokens("acesso-1", Some("renovacao-1")));
    let mut harness = Harness::new();
    let mut profile = harness
        .save(
            provider.profile(FlowKind::AuthorizationCode),
            SecretChange::Keep,
        )
        .unwrap();
    harness.authorize(&mut profile, "state={state}&code=codigo-1");

    harness.locked.store(true, Ordering::SeqCst);
    assert!(forget(&profile, &harness.vault).is_err());
    harness.locked.store(false, Ordering::SeqCst);
    assert_eq!(harness.authorization(&profile).unwrap(), "Bearer acesso-1");

    let cleared = forget(&profile, &harness.vault).unwrap();
    assert_eq!(cleared.metadata, TokenMetadata::default());
    assert!(harness.authorization(&profile).is_err());
    for reference in [
        profile.metadata.access_token,
        profile.metadata.refresh_token,
    ] {
        assert!(harness.vault.resolve(&reference.unwrap()).is_err());
    }
}

#[test]
fn trocar_de_provedor_apaga_os_tokens_antes_de_salvar() {
    let provider = Provider::start(|_| tokens("acesso-1", None));
    let mut harness = Harness::new();
    let mut profile = harness
        .save(
            provider.profile(FlowKind::ClientCredentials),
            SecretChange::Set(SecretValue::new(SECRET)),
        )
        .unwrap();
    harness.renew(&mut profile);

    // Outro nome não muda o provedor.
    let renamed = Profile {
        name: "Contas".into(),
        ..profile.clone()
    };
    let profile = harness.save(renamed, SecretChange::Keep).unwrap();
    assert_eq!(harness.authorization(&profile).unwrap(), "Bearer acesso-1");

    let moved = Profile {
        token_url: "https://outro.exemplo/token".into(),
        ..profile.clone()
    };
    let moved = harness.save(moved, SecretChange::Keep).unwrap();
    assert_eq!(moved.metadata, TokenMetadata::default());
    assert!(harness.authorization(&moved).is_err());

    let public = harness.save(moved.clone(), SecretChange::Remove);
    assert!(public.is_err(), "Client Credentials exige o segredo");
    assert!(harness.vault.resolve(&moved.client_secret.unwrap()).is_ok());
}

#[test]
fn trocar_de_provedor_com_cofre_bloqueado_e_recusado() {
    let provider = Provider::start(|_| tokens("acesso-1", Some("renovacao-1")));
    let mut harness = Harness::new();
    let mut profile = harness
        .save(
            provider.profile(FlowKind::AuthorizationCode),
            SecretChange::Keep,
        )
        .unwrap();
    assert_eq!(
        harness.authorize(&mut profile, "state={state}&code=codigo-1"),
        None
    );
    let before = harness.file();
    harness.locked.store(true, Ordering::SeqCst);
    let moved = Profile {
        token_url: "https://outro.exemplo/token".into(),
        ..profile.clone()
    };
    let error = harness.save(moved, SecretChange::Keep).unwrap_err();
    assert!(error.contains("Os tokens não foram apagados"), "{error}");
    assert_eq!(harness.file(), before);
    assert_eq!(harness.saved(&profile.id), Some(profile.clone()));
    harness.locked.store(false, Ordering::SeqCst);
    assert_eq!(harness.authorization(&profile).unwrap(), "Bearer acesso-1");
}

#[test]
fn trocar_de_provedor_apaga_token_orfao_do_cofre() {
    let provider = Provider::start(|_| tokens("acesso-1", Some("renovacao-1")));
    let mut harness = Harness::new();
    let mut profile = harness
        .save(
            provider.profile(FlowKind::AuthorizationCode),
            SecretChange::Keep,
        )
        .unwrap();
    harness.authorize(&mut profile, "state={state}&code=codigo-1");
    let items: Vec<SecretRef> = ["access", "refresh"]
        .into_iter()
        .map(|suffix| SecretRef::keyring(format!("{}.{suffix}", profile.id)).unwrap())
        .collect();
    assert!(items.iter().all(|item| harness.vault.resolve(item).is_ok()));

    // O arquivo perdeu as referências, mas o cofre ainda tem os tokens.
    let orphan = Profile {
        metadata: TokenMetadata::default(),
        ..profile.clone()
    };
    harness.store.save_oauth_profile(&orphan).unwrap();
    let moved = Profile {
        token_url: "https://outro.exemplo/token".into(),
        ..orphan.clone()
    };
    assert!(items.iter().all(|item| harness.vault.resolve(item).is_ok()));
    harness.save(moved, SecretChange::Keep).unwrap();
    assert!(
        items
            .iter()
            .all(|item| harness.vault.resolve(item).is_err())
    );
}

#[test]
fn caminho_de_retorno_invalido_nao_chega_ao_arquivo() {
    let provider = Provider::start(|_| tokens("acesso-1", None));
    let mut harness = Harness::new();
    for path in ["callback", "/call?back", "/com espaco", "/fim#x"] {
        let profile = Profile {
            path: path.into(),
            ..provider.profile(FlowKind::AuthorizationCode)
        };
        let error = harness.save(profile, SecretChange::Keep).unwrap_err();
        assert!(error.contains("caminho de retorno"), "{error}");
    }
    assert!(!harness.directory.join("desktop.json").exists());
}

#[test]
fn configuracao_invalida_nao_chega_ao_arquivo() {
    let provider = Provider::start(|_| tokens("acesso-1", None));
    let mut harness = Harness::new();
    let valid = provider.profile(FlowKind::AuthorizationCode);
    for profile in [
        Profile {
            token_url: "https://usuario:senha-na-url@exemplo.com/token".into(),
            ..valid.clone()
        },
        Profile {
            authorization_url: "http://exemplo.com/authorize".into(),
            ..valid.clone()
        },
        Profile {
            client_id: String::new(),
            ..valid.clone()
        },
    ] {
        assert!(harness.save(profile, SecretChange::Keep).is_err());
    }
    assert!(!harness.directory.join("desktop.json").exists());

    harness.save(valid.clone(), SecretChange::Keep).unwrap();
    // Uma referência de outro item no arquivo não é aceita como segredo do cliente.
    let file = harness.file().replace(
        "\"client_secret\": null",
        "\"client_secret\": \"myhttp-secret://keyring/outro.client\"",
    );
    let path = harness.directory.join("desktop.json");
    fs::write(&path, file).unwrap();
    let mut reopened = Store::open(Some(path));
    assert!(reopened.oauth_profiles().is_err());
    assert!(reopened.save_oauth_profile(&valid).is_err());
}
