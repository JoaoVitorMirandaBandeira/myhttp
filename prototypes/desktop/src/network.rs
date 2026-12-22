//! Proxy, certificados e cookies de um workspace, gravados em um arquivo local fora dele.
//!
//! Nada aqui depende do GPUI. O arquivo fica no diretório de dados do usuário, com permissão
//! 0600: nada disso entra no workspace nem em exportações de coleção.

use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use myhttp_transport::{
    ClientIdentity, CookieInfo, CookieJar, ErrorKind, ProxyOptions, TransportError,
    TransportOptions,
};
use serde_json::{Value, json};

use crate::live_http::Clients;

mod pem;

#[cfg(test)]
mod tests;

const VERSION: u64 = 1;
/// Um pacote de CAs do sistema fica bem abaixo disto.
const MAX_CERTIFICATE_BYTES: u64 = 4 * 1024 * 1024;
const PROXY_CREDENTIALS: &str = "A URL do proxy não pode conter \"@\" (usuario:senha@host): \
    a senha não é gravada, e proxy com autenticação ainda não é suportado na janela.";

/// O que se configura na tela. Certificados e chave são só caminhos.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub proxy: String,
    /// Destinos sem proxy, separados por vírgula ou espaço.
    pub no_proxy: String,
    pub ca: String,
    pub certificate: String,
    pub key: String,
}

impl Settings {
    pub fn trimmed(mut self) -> Self {
        self.proxy = self.proxy.trim().to_owned();
        self.no_proxy = self.no_proxy.trim().to_owned();
        self
    }
}

/// Estado de rede do workspace aberto, compartilhado entre a janela e os envios.
pub struct Network {
    location: Option<Location>,
    jar: CookieJar,
    /// Também serializa as gravações: um envio que termina não repõe cookies apagados.
    inner: Mutex<Inner>,
}

struct Location {
    file: PathBuf,
    workspace: String,
}

struct Inner {
    settings: Settings,
    /// Último conteúdo lido ou gravado; só o que difere dele é gravado.
    written: String,
    /// O arquivo existe e não foi entendido: nada é gravado nem enviado.
    load_error: Option<String>,
    /// O arquivo foi lido, mas a configuração não monta o cliente: envios falham, e a tela
    /// avisa. Os campos seguem editáveis e a gravação não é bloqueada.
    settings_error: Option<String>,
    write_error: Option<String>,
    clients: Option<Clients>,
}

/// Grava os cookies ao sair de escopo, também quando o envio é cancelado.
pub struct PersistOnDrop(pub Arc<Network>);

impl Drop for PersistOnDrop {
    fn drop(&mut self) {
        self.0.persist();
    }
}

impl Network {
    /// `directory` guarda um arquivo por workspace, identificado pelo caminho dele.
    pub fn open(directory: Option<PathBuf>, workspace: Option<&Path>) -> Self {
        let location = directory.zip(workspace).map(|(directory, workspace)| {
            let workspace = identity(workspace);
            Location {
                file: directory.join(format!("{:016x}.json", fnv1a(workspace.as_os_str()))),
                workspace: workspace.to_string_lossy().into_owned(),
            }
        });
        let jar = CookieJar::new();
        let mut inner = Inner {
            settings: Settings::default(),
            written: String::new(),
            load_error: None,
            settings_error: None,
            write_error: None,
            clients: None,
        };
        if let Some(location) = &location {
            let loaded = match fs::read(&location.file) {
                Ok(bytes) => parse(&bytes, &location.workspace, &jar),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
                Err(error) => Err(error.to_string()),
            };
            match loaded {
                Ok(settings) => {
                    // Como o envio a usaria, sem `trimmed()`: é o que `clients()` lê.
                    match check(&settings, &jar) {
                        Ok(client) => inner.clients = Some(client),
                        Err(reason) => inner.settings_error = Some(reason),
                    }
                    inner.settings = settings;
                }
                Err(reason) => {
                    inner.load_error = Some(format!(
                        "Erro ao abrir as preferências de rede em {}: {reason} O envio real e a gravação estão bloqueados; corrija ou remova o arquivo e reabra o myhttp.",
                        location.file.display()
                    ));
                }
            }
        }
        let network = Self {
            location,
            jar,
            inner: Mutex::new(inner),
        };
        {
            let mut inner = network.lock();
            inner.written = network.document(&inner.settings).unwrap_or_default();
        }
        network
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn settings(&self) -> Settings {
        self.lock().settings.clone()
    }

    /// Falha ao abrir, configuração que não envia, ou a última falha ao gravar.
    pub fn error(&self) -> Option<String> {
        let inner = self.lock();
        inner
            .load_error
            .clone()
            .or_else(|| inner.settings_error.clone())
            .or_else(|| inner.write_error.clone())
    }

    /// Valida, grava e passa a usar a configuração. Em caso de erro, nada muda.
    pub fn save(&self, settings: Settings) -> Result<(), String> {
        if let Some(error) = &self.lock().load_error {
            return Err(error.clone());
        }
        let settings = settings.trimmed();
        let client = check(&settings, &self.jar)?;
        let mut inner = self.lock();
        let previous = std::mem::replace(&mut inner.settings, settings);
        match self.write(&mut inner) {
            Ok(()) => {
                inner.clients = Some(client);
                inner.settings_error = None;
                inner.write_error = None;
                Ok(())
            }
            Err(error) => {
                inner.settings = previous;
                Err(error)
            }
        }
    }

    /// Clientes com a configuração salva. Os certificados são relidos a cada envio, e os
    /// clientes, com as conexões abertas, só são refeitos quando algo muda.
    pub fn clients(&self) -> Result<Clients, TransportError> {
        let settings = {
            let inner = self.lock();
            if let Some(error) = &inner.load_error {
                return Err(TransportError::invalid_request(error.clone()));
            }
            inner.settings.clone()
        };
        let options = options(&settings, &self.jar)?;
        let cached = self.lock().clients.clone();
        if let Some(clients) = cached.filter(|clients| *clients.limited.options() == options) {
            return Ok(clients);
        }
        let clients = build(options)?;
        // Um certificado que voltou a ser lido torna o aviso de abertura obsoleto.
        let mut inner = self.lock();
        inner.clients = Some(clients.clone());
        inner.settings_error = None;
        Ok(clients)
    }

    pub fn cookies(&self) -> Vec<CookieInfo> {
        self.jar.list()
    }

    /// O suficiente para reconhecer o cookie, nunca o valor inteiro.
    pub fn cookie_preview(&self, cookie: &CookieInfo) -> String {
        let value = self
            .jar
            .value(&cookie.domain, &cookie.path, &cookie.name)
            .unwrap_or_default();
        let length = value.chars().count();
        if length > 12 {
            let start: String = value.chars().take(4).collect();
            format!("{start}… ({length} caracteres)")
        } else {
            format!("•••• ({length} caracteres)")
        }
    }

    pub fn cookies_enabled(&self) -> bool {
        self.jar.is_enabled()
    }

    pub fn set_cookies_enabled(&self, enabled: bool) {
        self.change_cookies(|jar| jar.set_enabled(enabled));
    }

    pub fn remove_cookie(&self, cookie: &CookieInfo) {
        self.change_cookies(|jar| {
            jar.remove(&cookie.domain, &cookie.path, &cookie.name);
        });
    }

    pub fn clear_cookies(&self) {
        self.change_cookies(CookieJar::clear);
    }

    fn change_cookies(&self, change: impl FnOnce(&CookieJar)) {
        let mut inner = self.lock();
        change(&self.jar);
        self.persist_locked(&mut inner);
    }

    /// Grava os cookies recebidos. A falha aparece na tela de rede.
    pub fn persist(&self) {
        self.persist_locked(&mut self.lock());
    }

    fn persist_locked(&self, inner: &mut Inner) {
        if inner.load_error.is_none() {
            inner.write_error = self.write(inner).err();
        }
    }

    fn write(&self, inner: &mut Inner) -> Result<(), String> {
        let document = self.document(&inner.settings)?;
        if document == inner.written {
            return Ok(());
        }
        let location = self.location.as_ref().ok_or(
            "Sem diretório de dados (XDG_DATA_HOME ou HOME). Preferências de rede e cookies não são gravados.",
        )?;
        write_private(&location.file, document.as_bytes()).map_err(|error| {
            format!(
                "Não foi possível gravar {}: {error}",
                location.file.display()
            )
        })?;
        inner.written = document;
        Ok(())
    }

    /// Conteúdo do arquivo. Cookies de sessão ficam só na memória.
    fn document(&self, settings: &Settings) -> Result<String, String> {
        let failed = || "Não foi possível serializar os cookies.".to_owned();
        let json = self.jar.to_json().map_err(|_| failed())?;
        let mut cookies: Vec<Value> = serde_json::from_str(&json).map_err(|_| failed())?;
        // O jar não tem ordem fixa; sem ordenar, cada envio pareceria uma mudança.
        cookies.sort_by_cached_key(Value::to_string);
        let workspace = self
            .location
            .as_ref()
            .map_or("", |location| location.workspace.as_str());
        Ok(json!({
            "version": VERSION,
            "workspace": workspace,
            "proxy": settings.proxy,
            "no_proxy": settings.no_proxy,
            "ca": settings.ca,
            "certificate": settings.certificate,
            "key": settings.key,
            "cookies_enabled": self.jar.is_enabled(),
            "cookies": cookies,
        })
        .to_string())
    }
}

fn parse(bytes: &[u8], workspace: &str, jar: &CookieJar) -> Result<Settings, String> {
    // O erro do serde_json é omitido porque o arquivo contém cookies.
    let invalid = || "o conteúdo não é válido.".to_owned();
    let document: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if document["version"].as_u64() != Some(VERSION) {
        return Err("a versão do arquivo é desconhecida.".to_owned());
    }
    if document["workspace"].as_str() != Some(workspace) {
        return Err("o arquivo pertence a outro workspace.".to_owned());
    }
    let text = |key: &str| {
        document[key]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    let settings = Settings {
        proxy: text("proxy")?,
        no_proxy: text("no_proxy")?,
        ca: text("ca")?,
        certificate: text("certificate")?,
        key: text("key")?,
    };
    check_proxy(&settings.proxy).map_err(|error| error.to_string())?;
    let enabled = document["cookies_enabled"].as_bool().ok_or_else(invalid)?;
    let cookies = document.get("cookies").filter(|value| value.is_array());
    jar.load_json(&cookies.ok_or_else(invalid)?.to_string())
        .map_err(|error| error.to_string())?;
    jar.set_enabled(enabled);
    Ok(settings)
}

/// Antes de interpretar a URL: sem esquema, `usuario:senha@host` seria lido de outro jeito.
fn check_proxy(proxy: &str) -> Result<(), TransportError> {
    if proxy.contains('@') {
        return Err(TransportError::proxy(PROXY_CREDENTIALS));
    }
    Ok(())
}

/// As opções de transporte de uma configuração, lendo os arquivos que ela cita.
pub fn options(settings: &Settings, jar: &CookieJar) -> Result<TransportOptions, TransportError> {
    let mut options = TransportOptions {
        cookie_jar: Some(jar.clone()),
        ..TransportOptions::default()
    };
    check_proxy(&settings.proxy)?;
    if !settings.proxy.is_empty() {
        let no_proxy = settings
            .no_proxy
            .split(|ch: char| ch == ',' || ch.is_whitespace())
            .filter(|entry| !entry.is_empty());
        options.proxy = Some(ProxyOptions::new(settings.proxy.as_str()).with_no_proxy(no_proxy));
    }
    if !settings.ca.is_empty() {
        options.tls.additional_root_certs =
            read_der("CA adicional", &settings.ca, pem::certificates)?;
    }
    match (settings.certificate.is_empty(), settings.key.is_empty()) {
        (true, true) => {}
        (false, false) => {
            let chain = read_der(
                "Certificado do cliente",
                &settings.certificate,
                pem::certificates,
            )?;
            let key = read_der("Chave do cliente", &settings.key, pem::private_key)?;
            options.tls.client_identity = Some(ClientIdentity::new(chain, key));
        }
        _ => {
            return Err(TransportError::tls(
                "Informe o certificado e a chave do cliente juntos.",
            ));
        }
    }
    Ok(options)
}

fn read_der<T>(
    label: &str,
    path: &str,
    decode: impl FnOnce(&[u8]) -> Result<T, &'static str>,
) -> Result<T, TransportError> {
    let fail = |reason: &str| TransportError::tls(format!("{label}: {reason} ({path})"));
    let unreadable = |_| fail("não foi possível ler o arquivo");
    let metadata = fs::metadata(path).map_err(unreadable)?;
    // Um FIFO ou dispositivo travaria a leitura.
    if !metadata.is_file() || metadata.len() > MAX_CERTIFICATE_BYTES {
        return Err(fail("não é um arquivo de certificado ou chave"));
    }
    let bytes = fs::read(path).map_err(unreadable)?;
    decode(&bytes).map_err(fail)
}

/// Monta o cliente da configuração como o envio o faria. Salvar e abrir usam esta mesma
/// validação, para que a tela não aceite como válido o que falha no envio.
fn check(settings: &Settings, jar: &CookieJar) -> Result<Clients, String> {
    options(settings, jar)
        .and_then(build)
        .map_err(|error| describe(&error))
}

fn build(options: TransportOptions) -> Result<Clients, TransportError> {
    Clients::new(options).map_err(|error| match error.kind() {
        // Ao criar o cliente, só o proxy recusa a configuração como requisição inválida.
        ErrorKind::InvalidRequest => TransportError::proxy(error.message()),
        _ => error,
    })
}

fn describe(error: &TransportError) -> String {
    match error.kind() {
        ErrorKind::Proxy => format!("Falha de proxy: {error}"),
        ErrorKind::Tls => format!("Falha de TLS: {error}"),
        _ => error.to_string(),
    }
}

/// Caminho que identifica o workspace, igual antes e depois de o arquivo existir.
fn identity(workspace: &Path) -> PathBuf {
    let absolute = std::path::absolute(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    for ancestor in absolute.ancestors() {
        if let Ok(real) = ancestor.canonicalize() {
            return match absolute.strip_prefix(ancestor) {
                Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                _ => real,
            };
        }
    }
    absolute
}

/// FNV-1a: o nome do arquivo não pode mudar com a versão do Rust, como mudaria o
/// `DefaultHasher`.
fn fnv1a(path: &std::ffi::OsStr) -> u64 {
    path.as_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
        })
}

/// Grava em um arquivo novo com permissão 0600 e o renomeia sobre o anterior.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let temporary = directory.join(format!(
        ".{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(directory)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
