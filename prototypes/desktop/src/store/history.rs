//! Histórico de envios: o que sai da tela para o arquivo e como uma entrada volta a ser
//! um rascunho. Nada aqui depende do GPUI nem envia requisições.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use myhttp_core::{Collection, Environment, Request};
use myhttp_history::{
    Entry, ErrorKind, Execution, Filter, History, HistoryError, Outcome, Redactor, Retention,
    ResponseCopy, SavedResponse,
};
use myhttp_transport::{HttpResponse, HttpVersion, ResponseTiming};

use super::{Edit, Screen, Store, file_path};
use crate::demo::Exchange;

/// O que a tela tinha no momento do envio. É montado antes dele, porque a requisição e o
/// ambiente podem mudar até a resposta chegar.
pub struct Snapshot {
    collection: Collection,
    request: Request,
    environment: Option<Environment>,
    /// Valores das variáveis secretas ou de credencial.
    secrets: Vec<String>,
}

/// O que foi de fato despachado.
pub struct Dispatch {
    pub url: String,
    pub credentials: Vec<String>,
    /// O do envio preparado, que conhece os valores lidos do cofre.
    pub redactor: Redactor,
    pub sent_at: SystemTime,
}

impl Snapshot {
    /// Acrescenta valores que um script trouxe para o envio: o histórico os apaga do registro.
    pub fn with_secrets(mut self, values: Vec<String>) -> Self {
        self.secrets.extend(values);
        self
    }

    /// `response` é a cópia da resposta recebida, se houve uma. O histórico só a guarda se a opção
    /// estiver ligada.
    pub fn record(
        &self,
        history: &History,
        dispatch: &Dispatch,
        outcome: Outcome,
        duration: Duration,
        response: Option<ResponseCopy>,
        now: SystemTime,
    ) -> Result<(), HistoryError> {
        // O núcleo do histórico só reconhece variáveis pelo nome. Uma marcada como secreta
        // na janela, ou lida do cofre, com nome comum, precisa chegar pelo redator. Um só
        // redator, para o segredo mais longo ser apagado antes dos que estão dentro dele.
        let redactor = dispatch.redactor.with(
            self.secrets
                .iter()
                .chain(&dispatch.credentials)
                .filter(|secret| !secret.trim().is_empty())
                .cloned(),
        );
        let execution = Execution {
            collection: &self.collection,
            request: &self.request,
            environment: self.environment.as_ref(),
            url: &dispatch.url,
            sent_at: dispatch.sent_at,
            outcome,
            duration,
        };
        history
            .record_with_response(execution, &redactor, response, now)
            .map(|_| ())
    }
}

type Deliver = Box<dyn FnOnce(Outcome, Duration, Option<ResponseCopy>)>;

/// Um envio despachado à espera do desfecho, entregue uma única vez. Cancelar, fechar a
/// aba ou excluir a requisição derruba a tarefa do envio no meio da espera; por isso,
/// descartado sem desfecho, ele é registrado como cancelado.
pub struct Recording {
    deliver: Option<Deliver>,
    started: Instant,
}

impl Recording {
    pub fn new(deliver: impl FnOnce(Outcome, Duration, Option<ResponseCopy>) + 'static) -> Self {
        Self {
            deliver: Some(Box::new(deliver)),
            started: Instant::now(),
        }
    }

    /// Entrega o desfecho, com a cópia da resposta recebida se houve uma. Sem `duration`, vale o
    /// tempo de espera.
    pub fn finish_with_response(
        mut self,
        outcome: Outcome,
        duration: Option<Duration>,
        response: Option<ResponseCopy>,
    ) {
        self.deliver(outcome, duration, response);
    }

    fn deliver(
        &mut self,
        outcome: Outcome,
        duration: Option<Duration>,
        response: Option<ResponseCopy>,
    ) {
        if let Some(deliver) = self.deliver.take() {
            deliver(
                outcome,
                duration.unwrap_or_else(|| self.started.elapsed()),
                response,
            );
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.deliver(Outcome::Failure(ErrorKind::Cancelled), None, None);
    }
}

/// Entradas e configurações lidas do arquivo.
#[derive(Default)]
pub struct Listing {
    /// Sem filtro, de onde saem as opções de coleção e método.
    pub all: Vec<Entry>,
    pub shown: Vec<Entry>,
    pub retention: Retention,
    /// Se as respostas são guardadas.
    pub keep_responses: bool,
}

pub fn load_history(history: &History, filter: &Filter) -> Result<Listing, HistoryError> {
    Ok(Listing {
        all: history.list(&Filter::default())?,
        shown: history.list(filter)?,
        retention: history.retention()?,
        keep_responses: history.keep_responses()?,
    })
}

/// A retenção só é aplicada ao gravar; na abertura, o que venceu também sai.
pub fn prune_history(history: &History, now: SystemTime) -> Result<(), HistoryError> {
    history.set_retention(history.retention()?, now)
}

/// Uma entrada pronta para virar aba.
pub struct Reopened {
    /// Sem ID: salvar cria outra requisição e não toca na original.
    pub request: Request,
    /// Ausente se a coleção do envio não existe mais.
    pub collection_id: Option<String>,
    pub warnings: Vec<String>,
}

/// Aviso quando o ambiente ativo não é o do envio. `id` vazio é um ambiente ainda não
/// salvo, que só dá para comparar pelo nome.
pub fn environment_warning(
    sent: Option<(&str, &str)>,
    active: Option<(&str, &str)>,
) -> Option<String> {
    let same = match (sent, active) {
        (None, None) => true,
        (Some((sent_id, sent_name)), Some((id, name))) => {
            if sent_id.is_empty() || id.is_empty() {
                sent_name == name
            } else {
                sent_id == id
            }
        }
        _ => false,
    };
    if same {
        return None;
    }
    let sent = sent.map_or_else(
        || "não usou ambiente".to_owned(),
        |(_, name)| format!("usou o ambiente \"{name}\""),
    );
    let active = active.map_or_else(
        || "agora não há ambiente ativo".to_owned(),
        |(_, name)| format!("o ativo agora é \"{name}\""),
    );
    Some(format!("O envio original {sent}; {active}."))
}

/// A resposta guardada como se tivesse acabado de chegar, para a aba de revisão. Os tempos que o
/// histórico não guarda (primeiro byte) saem zerados.
pub fn saved_exchange(entry: &Entry, saved: SavedResponse) -> Exchange {
    let content_type = saved
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.clone());
    let version = match entry.http_version.as_deref() {
        Some("HTTP/1.0") => HttpVersion::Http10,
        Some("HTTP/1.1") => HttpVersion::Http11,
        Some("HTTP/2") => HttpVersion::Http2,
        _ => HttpVersion::Other,
    };
    // A URL guardada é a enviada, já limpa; se não der para ler, a resposta ainda aparece.
    let final_url = url::Url::parse(&entry.url)
        .or_else(|_| url::Url::parse("about:blank"))
        .unwrap_or_else(|_| url::Url::parse("https://invalid.invalid/").expect("URL fixa"));
    Exchange::from_http(HttpResponse {
        status: saved.status,
        reason: None,
        version,
        final_url,
        redirects: Vec::new(),
        headers: saved.headers,
        body: saved.body.into_bytes(),
        content_type,
        timing: ResponseTiming {
            ttfb: Duration::ZERO,
            total: Duration::from_millis(entry.duration_ms),
        },
    })
}

/// FNV-1a: o nome do arquivo precisa ser o mesmo entre execuções e versões do Rust.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Caminho absoluto, igual antes e depois de o workspace ser criado.
fn stable_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    absolute.canonicalize().unwrap_or_else(|_| {
        absolute
            .parent()
            .zip(absolute.file_name())
            .and_then(|(parent, name)| Some(parent.canonicalize().ok()?.join(name)))
            .unwrap_or(absolute)
    })
}

impl Store {
    /// Um arquivo por workspace, sempre no diretório de dados do usuário: ao lado de um
    /// workspace passado por argumento, ele poderia acabar num repositório.
    pub fn history_file(
        &self,
        data_home: Option<OsString>,
        home: Option<OsString>,
    ) -> Option<PathBuf> {
        let workspace = stable_path(self.path.as_deref()?);
        let data = file_path(None, data_home, home)?;
        let name = format!(
            "{:016x}.json",
            hash(workspace.as_os_str().as_encoded_bytes())
        );
        Some(data.parent()?.join("history").join(name))
    }

    /// `environment_id` é o ID no arquivo do ambiente ativo, ou vazio.
    pub fn history_snapshot(
        &self,
        edit: &Edit,
        screen: &Screen,
        environment_id: &str,
    ) -> Result<Snapshot, String> {
        let (scopes, request) = self.edited_scopes(edit, screen)?;
        let values = scopes.values(false, Some(&request));
        let secrets = scopes
            .sensitive(Some(&request))
            .iter()
            .filter_map(|name| values.get(name).cloned())
            .collect();
        let collection = scopes.workspace.collections[0].clone();
        let environment = scopes
            .workspace
            .environments
            .first()
            .cloned()
            .map(|mut environment| {
                environment.id = environment_id.to_owned();
                environment
            });
        Ok(Snapshot {
            collection,
            request,
            environment,
            secrets,
        })
    }

    pub fn reopen_history(&self, entry: &Entry) -> Reopened {
        let mut request = entry.draft();
        let collection_id = self
            .workspace()
            .collections
            .iter()
            .find(|collection| collection.id == entry.collection_id)
            .map(|collection| collection.id.clone());
        let mut warnings = Vec::new();
        if entry.body_omitted {
            warnings.push("O corpo não é guardado: preencha antes de enviar.".to_owned());
        }
        if entry.redacted {
            warnings.push(
                "Credenciais e outros valores sensíveis foram retirados ou mascarados: confira antes de enviar."
                    .to_owned(),
            );
        }
        if collection_id.is_none() {
            // A pasta era da outra coleção.
            request.folder.clear();
            warnings.push(format!(
                "A coleção \"{}\" não existe mais: a cópia usa as variáveis e a autenticação da primeira coleção.",
                entry.collection_name
            ));
        }
        Reopened {
            request,
            collection_id,
            warnings,
        }
    }
}
