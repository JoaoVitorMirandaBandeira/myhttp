use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::atomic::AtomicUsize,
    thread,
    time::Duration,
};

use myhttp_core::PreparedRequest;
use myhttp_transport::{CancelHandle, HttpRuntime, TransportClient, TransportOptions};

use super::*;

/// Diretório temporário próprio de cada teste, com o workspace fora da pasta de rede.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "myhttp-network-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("projeto")).unwrap();
        Self(path)
    }

    fn workspace(&self) -> PathBuf {
        self.0.join("projeto/desktop.json")
    }

    fn open(&self) -> Network {
        self.open_workspace(&self.workspace())
    }

    fn open_workspace(&self, workspace: &Path) -> Network {
        Network::open(Some(self.0.join("rede")), Some(workspace))
    }

    fn write(&self, name: &str, content: &[u8]) -> String {
        let path = self.0.join(name);
        fs::write(&path, content).unwrap();
        path.to_str().unwrap().to_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn file(network: &Network) -> PathBuf {
    network.location.as_ref().unwrap().file.clone()
}

/// Servidor em loopback que mantém a conexão e define três cookies, um deles de sessão.
fn server() -> String {
    const RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\n\
        Set-Cookie: longo=abcdefghijklmnopqrstuvwxyz; Max-Age=3600\r\n\
        Set-Cookie: curto=segredo; Max-Age=3600\r\n\
        Set-Cookie: sessao=temporario\r\n\
        Content-Length: 0\r\n\r\n";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            thread::spawn(move || {
                let mut buffer = Vec::new();
                let mut chunk = [0; 1024];
                while let Ok(read @ 1..) = stream.read(&mut chunk) {
                    buffer.extend_from_slice(&chunk[..read]);
                    while let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                        buffer.drain(..end + 4);
                        if stream.write_all(RESPONSE).is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    url
}

fn send(runtime: &HttpRuntime, network: &Network, url: &str) -> Result<u16, TransportError> {
    let request = PreparedRequest {
        method: http::Method::GET,
        url: url.parse().unwrap(),
        headers: Vec::new(),
        body: None,
    };
    let client = network.clients()?.limited;
    let response = runtime.send_blocking(&client, &request, CancelHandle::new())?;
    Ok(response.status)
}

fn names(network: &Network) -> Vec<String> {
    network
        .cookies()
        .into_iter()
        .map(|cookie| cookie.name)
        .collect()
}

fn settings() -> Settings {
    Settings {
        proxy: "http://127.0.0.1:3128".into(),
        no_proxy: "localhost, .interno".into(),
        ..Settings::default()
    }
}

#[test]
fn saves_and_reads_settings_and_persistent_cookies() {
    let directory = TempDir::new();
    let runtime = HttpRuntime::new().unwrap();
    let url = server();
    let network = directory.open();
    network.persist();
    assert!(!file(&network).exists(), "nada a gravar no estado inicial");

    send(&runtime, &network, &url).unwrap();
    assert_eq!(names(&network), ["curto", "longo", "sessao"]);
    network.persist();
    network.save(settings()).unwrap();
    network.set_cookies_enabled(false);
    assert_eq!(network.error(), None);

    let reopened = directory.open();
    assert_eq!(reopened.error(), None);
    assert_eq!(reopened.settings(), settings());
    assert!(!reopened.cookies_enabled());
    assert_eq!(names(&reopened), ["curto", "longo"]);

    reopened.set_cookies_enabled(true);
    assert!(directory.open().cookies_enabled());
}

#[test]
fn removed_cookies_stay_removed() {
    let directory = TempDir::new();
    let runtime = HttpRuntime::new().unwrap();
    let url = server();
    let network = directory.open();
    send(&runtime, &network, &url).unwrap();
    network.persist();

    let first = network.cookies().remove(0);
    network.remove_cookie(&first);
    assert_eq!(names(&directory.open()), ["longo"]);
    network.clear_cookies();
    assert!(names(&directory.open()).is_empty());
}

#[test]
fn a_cookie_preview_never_holds_the_whole_value() {
    let directory = TempDir::new();
    let runtime = HttpRuntime::new().unwrap();
    let url = server();
    let network = directory.open();
    send(&runtime, &network, &url).unwrap();

    let previews: Vec<_> = network
        .cookies()
        .iter()
        .map(|cookie| network.cookie_preview(cookie))
        .collect();
    assert_eq!(
        previews,
        [
            "•••• (7 caracteres)",
            "abcd… (26 caracteres)",
            "•••• (10 caracteres)"
        ]
    );
}

#[test]
fn each_workspace_has_its_own_settings_and_cookies() {
    let directory = TempDir::new();
    let runtime = HttpRuntime::new().unwrap();
    let url = server();
    let network = directory.open();
    send(&runtime, &network, &url).unwrap();
    network.save(settings()).unwrap();

    let other = directory.open_workspace(&directory.0.join("projeto/outro.json"));
    assert_ne!(file(&other), file(&network));
    assert_eq!(other.settings(), Settings::default());
    assert!(other.cookies().is_empty());

    // Um arquivo copiado de outro workspace não é aceito.
    fs::copy(file(&network), file(&other)).unwrap();
    let other = directory.open_workspace(&directory.0.join("projeto/outro.json"));
    assert!(other.error().unwrap().contains("outro workspace"));
    assert!(other.cookies().is_empty());
}

#[test]
fn the_identity_does_not_change_when_the_workspace_is_created() {
    let directory = TempDir::new();
    let workspace = directory.0.join("novo/desktop.json");
    let before = file(&directory.open_workspace(&workspace));
    fs::create_dir_all(workspace.parent().unwrap()).unwrap();
    fs::write(&workspace, "{}").unwrap();
    assert_eq!(file(&directory.open_workspace(&workspace)), before);
    let indirect = directory.0.join("projeto/../novo/desktop.json");
    assert_eq!(file(&directory.open_workspace(&indirect)), before);
}

#[test]
fn the_file_is_private_and_outside_the_workspace() {
    let directory = TempDir::new();
    let network = directory.open();
    network.save(settings()).unwrap();
    let path = file(&network);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);

    fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
    network.save(Settings::default()).unwrap();
    assert_eq!(mode(&path), 0o600);
    assert_eq!(
        fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1,
        "nenhum temporário sobra"
    );
    assert_eq!(
        fs::read_dir(directory.0.join("projeto")).unwrap().count(),
        0
    );
}

#[test]
fn a_proxy_password_is_refused_and_never_written() {
    let directory = TempDir::new();
    let network = directory.open();
    network.save(settings()).unwrap();
    let before = fs::read_to_string(file(&network)).unwrap();

    for proxy in [
        "http://ana:s3nha@127.0.0.1:3128",
        "ana:s3nha@127.0.0.1:3128",
        "http://ana@127.0.0.1:3128",
    ] {
        let error = network
            .save(Settings {
                proxy: proxy.into(),
                ..settings()
            })
            .unwrap_err();
        assert!(error.contains("a senha não é gravada"), "{error}");
        assert!(!error.contains("s3nha"), "{error}");
    }
    assert_eq!(network.settings(), settings());
    assert_eq!(fs::read_to_string(file(&network)).unwrap(), before);

    // Escrita à mão no arquivo, a senha também não é usada.
    fs::write(
        file(&network),
        before.replace("http://127", "http://ana:s3nha@127"),
    )
    .unwrap();
    let error = directory.open().error().unwrap();
    assert!(!error.contains("s3nha"), "{error}");
}

#[test]
fn a_hand_edited_setting_that_cannot_send_is_reported_on_open_and_stays_editable() {
    let directory = TempDir::new();
    let network = directory.open();
    // Gravar algo cria o arquivo, que então é editado à mão.
    network.set_cookies_enabled(false);
    let path = file(&network);
    let before = fs::read_to_string(&path).unwrap();
    let edited = before.replace("\"proxy\":\"\"", "\"proxy\":\"https://127.0.0.1:3128\"");
    assert_ne!(edited, before);
    fs::write(&path, edited).unwrap();

    let reopened = directory.open();
    let error = reopened.error().expect("a tela avisa ao abrir");
    assert!(error.starts_with("Falha de proxy: "), "{error}");
    assert_eq!(reopened.settings().proxy, "https://127.0.0.1:3128");
    assert!(reopened.clients().is_err());
    // Gravar cookies não apaga o aviso.
    reopened.persist();
    assert_eq!(reopened.error().as_deref(), Some(error.as_str()));

    reopened.save(Settings::default()).unwrap();
    assert_eq!(reopened.error(), None);
}

#[test]
fn an_unreadable_file_blocks_sending_and_writing() {
    let directory = TempDir::new();
    let path = file(&directory.open());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "{ quebrado").unwrap();

    let network = directory.open();
    assert!(network.error().unwrap().contains("bloqueados"));
    assert!(network.clients().is_err());
    assert!(network.save(settings()).is_err());
    network.set_cookies_enabled(false);
    network.clear_cookies();
    assert_eq!(fs::read_to_string(&path).unwrap(), "{ quebrado");
}

#[test]
fn without_a_data_directory_sending_works_and_saving_explains() {
    let network = Network::open(None, None);
    assert!(network.clients().is_ok());
    network.persist();
    assert_eq!(network.error(), None);
    assert!(
        network
            .save(settings())
            .unwrap_err()
            .contains("Sem diretório de dados")
    );
    assert_eq!(network.settings(), Settings::default());
}

#[test]
fn builds_the_transport_options_from_pem_files() {
    let directory = TempDir::new();
    let ca = directory.write(
        "ca.pem",
        b"comentario\n-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\r\n\
          -----BEGIN CERTIFICATE-----\r\nBAU=\r\n-----END CERTIFICATE-----\r\n",
    );
    let certificate = directory.write("cliente.der", &[0x30, 0x00]);
    let key = directory.write(
        "chave.pem",
        b"-----BEGIN EC PARAMETERS-----\nBg==\n-----END EC PARAMETERS-----\n\
          -----BEGIN EC PRIVATE KEY-----\nBgc=\n-----END EC PRIVATE KEY-----\n",
    );
    let jar = CookieJar::new();
    let options = options(
        &Settings {
            ca,
            certificate,
            key,
            ..settings()
        },
        &jar,
    )
    .unwrap();

    assert_eq!(
        options.tls.additional_root_certs,
        [vec![1, 2, 3], vec![4, 5]]
    );
    assert!(options.tls.use_native_roots);
    assert_eq!(
        options.tls.client_identity,
        Some(ClientIdentity::new(vec![vec![0x30, 0x00]], vec![6, 7]))
    );
    assert_eq!(
        options.proxy,
        Some(ProxyOptions::new("http://127.0.0.1:3128").with_no_proxy(["localhost", ".interno"]))
    );
    assert_eq!(options.cookie_jar, Some(jar));
}

#[test]
fn certificate_and_key_problems_are_identified() {
    let directory = TempDir::new();
    let certificate = directory.write("cliente.der", &[0x30, 0x00]);
    let encrypted = directory.write(
        "cifrada.pem",
        b"-----BEGIN ENCRYPTED PRIVATE KEY-----\nAQID\n-----END ENCRYPTED PRIVATE KEY-----\n",
    );
    let legacy = directory.write(
        "antiga.pem",
        b"-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: X,00\n\n\
          AQID\n-----END RSA PRIVATE KEY-----\n",
    );
    let truncated = directory.write("cortado.pem", b"-----BEGIN CERTIFICATE-----\nAQID\n");
    let garbled = directory.write(
        "ruim.pem",
        b"-----BEGIN CERTIFICATE-----\nA!ID\n-----END CERTIFICATE-----\n",
    );
    let missing = directory.0.join("sumiu.pem").to_str().unwrap().to_owned();
    let identity = |certificate: &str, key: &str| Settings {
        certificate: certificate.into(),
        key: key.into(),
        ..Settings::default()
    };
    let ca = |path: &str| Settings {
        ca: path.into(),
        ..Settings::default()
    };

    for (settings, expected) in [
        (identity(&certificate, &encrypted), "protegidas por senha"),
        (identity(&certificate, &legacy), "protegidas por senha"),
        (identity(&certificate, ""), "juntos"),
        (identity("", &certificate), "juntos"),
        (ca(&encrypted), "nenhum certificado"),
        (ca(&truncated), "sem END"),
        (ca(&garbled), "base64"),
        (ca(&missing), "sumiu.pem"),
        (
            ca(directory.0.to_str().unwrap()),
            "não é um arquivo de certificado",
        ),
        // Recusado pelo transporte, com a mensagem dele.
        (ca(&certificate), "Certificado raiz adicional"),
        (
            identity(&certificate, &certificate),
            "Certificado de cliente em formato DER",
        ),
    ] {
        let network = Network::open(None, None);
        let error = network.save(settings).unwrap_err();
        assert!(error.starts_with("Falha de TLS: "), "{error}");
        assert!(error.contains(expected), "{expected}: {error}");
    }
}

/// Executa o `openssl` dentro do diretório, como a suíte do transporte; `args` é separado
/// por espaços.
fn openssl(directory: &Path, args: &str) {
    let output = std::process::Command::new("openssl")
        .args(args.split_whitespace())
        .current_dir(directory)
        .output()
        .expect("executar openssl");
    assert!(
        output.status.success(),
        "openssl {args}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_real_ca_and_client_identity_are_accepted_and_a_swapped_key_is_not() {
    let directory = TempDir::new();
    let extensions = directory.write(
        "cliente.cnf",
        b"[v3_client]\nbasicConstraints=CA:FALSE\nextendedKeyUsage=clientAuth\n",
    );
    for args in [
        "req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 1 -subj /CN=ca-de-teste",
        "req -newkey rsa:2048 -nodes -keyout cliente.key -out cliente.csr -subj /CN=cliente",
        &format!(
            "x509 -req -in cliente.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out cliente.pem -days 1 -extfile {extensions} -extensions v3_client"
        ),
    ] {
        openssl(&directory.0, args);
    }
    let path = |name: &str| directory.0.join(name).to_str().unwrap().to_owned();
    let valid = Settings {
        ca: path("ca.pem"),
        certificate: path("cliente.pem"),
        key: path("cliente.key"),
        ..Settings::default()
    };

    let network = directory.open();
    network.save(valid.clone()).unwrap();
    let reopened = directory.open();
    assert_eq!(reopened.settings(), valid);
    let client = reopened.clients().unwrap().limited;
    assert_eq!(client.options().tls.additional_root_certs.len(), 1);
    assert!(client.options().tls.client_identity.is_some());
    let stored = fs::read_to_string(file(&reopened)).unwrap();
    assert!(!stored.contains("BEGIN"), "só os caminhos são gravados");

    let error = network
        .save(Settings {
            key: path("ca.key"),
            ..valid.clone()
        })
        .unwrap_err();
    assert!(error.contains("não corresponde ao certificado"), "{error}");
    assert_eq!(network.settings(), valid);
}

#[test]
fn proxy_problems_are_reported_as_proxy_failures() {
    let network = Network::open(None, None);
    for (proxy, no_proxy) in [
        ("https://127.0.0.1:3128", ""),
        ("http://127.0.0.1:3128/caminho", ""),
        ("http://127.0.0.1:3128", "host:80"),
    ] {
        let error = network
            .save(Settings {
                proxy: proxy.into(),
                no_proxy: no_proxy.into(),
                ..Settings::default()
            })
            .unwrap_err();
        assert!(error.starts_with("Falha de proxy: "), "{error}");
    }

    let directory = TempDir::new();
    let runtime = HttpRuntime::new().unwrap();
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let network = directory.open();
    network
        .save(Settings {
            proxy: format!("http://{closed}"),
            ..Settings::default()
        })
        .unwrap();
    let error = send(&runtime, &network, "http://destino.invalid/").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Proxy, "{error}");
}

/// Clientes guardados são reaproveitados enquanto a configuração não muda, e refeitos quando ela
/// muda. A identidade é provada por uma marca no cliente de envio de arquivo: `clients()` só
/// compara o cliente comum, então a marca some exatamente quando os clientes são refeitos. Não
/// se contam conexões: quando o pool devolve a conexão é detalhe do `hyper`, e a contagem variava.
#[test]
fn the_client_is_reused_until_the_settings_change() {
    let runtime = HttpRuntime::new().unwrap();
    let url = server();
    let network = Network::open(None, None);
    send(&runtime, &network, &url).unwrap();

    let marked = Duration::from_secs(7);
    {
        let mut inner = network.lock();
        let clients = inner.clients.as_mut().expect("o envio guardou os clientes");
        clients.upload = TransportClient::new(TransportOptions {
            timeout: marked,
            ..clients.upload.options().clone()
        })
        .unwrap();
    }
    // Com cookies recebidos no meio, a marca continua: o cache não depende do conteúdo do jar.
    send(&runtime, &network, &url).unwrap();
    assert_eq!(
        network.clients().unwrap().upload.options().timeout,
        marked,
        "o mesmo cliente é reusado enquanto a configuração não muda"
    );

    // Sem onde gravar, a troca é feita direto no estado.
    network.lock().settings.proxy = url.clone();
    send(&runtime, &network, &url).unwrap();
    let changed = network.clients().unwrap();
    assert_eq!(
        changed.upload.options().timeout,
        Duration::MAX,
        "a troca da configuração refaz os clientes"
    );
    assert!(
        changed.limited.options().proxy.is_some(),
        "o cliente refeito usa o proxy novo"
    );
}
