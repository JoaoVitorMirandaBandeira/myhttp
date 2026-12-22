//! Corpo de envio por streaming: arquivo único ou formulário `multipart/form-data`.
//!
//! Os arquivos são abertos e medidos antes da conexão e lidos em blocos durante o envio.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use http::{HeaderName, HeaderValue, header};
use http_body_util::Full;
use hyper::body::{Body, Frame, SizeHint};
use rustls::crypto::SecureRandom;
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::error::{FileError, FileErrorReason, TransportError};

/// Tamanho do bloco lido de cada arquivo.
const CHUNK_BYTES: usize = 64 * 1024;
const DEFAULT_MIME: &str = "application/octet-stream";

/// Corpo enviado por streaming, sem carregar arquivos inteiros na memória.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadBody {
    /// O conteúdo do arquivo é o corpo. O `Content-Type` é o dos cabeçalhos da requisição.
    File(PathBuf),
    /// Formulário `multipart/form-data`, na ordem dada; nomes podem se repetir.
    Multipart(Vec<MultipartField>),
}

/// Campo de um formulário multipart.
#[derive(Clone, PartialEq, Eq)]
pub enum MultipartField {
    Text {
        name: String,
        value: String,
    },
    File {
        name: String,
        path: PathBuf,
        /// Nome enviado; sem ele, vale o nome do arquivo no caminho.
        file_name: Option<String>,
        /// MIME enviado; sem ele, `application/octet-stream`.
        content_type: Option<String>,
    },
}

impl fmt::Debug for MultipartField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text { name, .. } => formatter
                .debug_struct("Text")
                .field("name", name)
                .field("value", &"[REDACTED]")
                .finish(),
            Self::File {
                name,
                path,
                file_name,
                content_type,
            } => formatter
                .debug_struct("File")
                .field("name", name)
                .field("path", path)
                .field("file_name", file_name)
                .field("content_type", content_type)
                .finish(),
        }
    }
}

impl MultipartField {
    /// Indica se `needle` aparece em algum texto do campo que vai para o corpo.
    fn mentions(&self, needle: &str) -> bool {
        match self {
            Self::Text { name, value } => name.contains(needle) || value.contains(needle),
            Self::File {
                name,
                path,
                file_name,
                content_type,
            } => {
                name.contains(needle)
                    || sent_file_name(path, file_name.as_deref()).contains(needle)
                    || content_type
                        .as_deref()
                        .is_some_and(|mime| mime.contains(needle))
            }
        }
    }
}

/// Falha de arquivo ocorrida durante o envio, registrada pelo corpo para quem aguarda a resposta.
///
/// Não depende da cadeia de erros do `hyper`, que no HTTP/2 envia o corpo em outra tarefa.
#[derive(Clone, Default)]
pub(crate) struct UploadFailure(Arc<FailureState>);

#[derive(Default)]
struct FailureState {
    error: OnceLock<FileError>,
    signal: CancellationToken,
}

impl UploadFailure {
    fn set(&self, error: FileError) {
        let _ = self.0.error.set(error);
        self.0.signal.cancel();
    }

    pub(crate) fn error(&self) -> Option<TransportError> {
        self.0.error.get().cloned().map(TransportError::file)
    }

    /// Só retorna quando o corpo falha.
    pub(crate) async fn wait(&self) -> TransportError {
        self.0.signal.cancelled().await;
        match self.error() {
            Some(error) => error,
            None => std::future::pending().await,
        }
    }
}

/// Corpo aberto para um salto, com os cabeçalhos que o descrevem.
pub(crate) struct OpenUpload {
    pub(crate) body: RequestBody,
    pub(crate) failure: UploadFailure,
    pub(crate) guard: UploadGuard,
    length: u64,
    content_type: Option<HeaderValue>,
}

impl OpenUpload {
    /// Substitui os cabeçalhos manuais que descrevem o corpo pelos medidos.
    pub(crate) fn apply_headers(&self, headers: &mut Vec<(HeaderName, HeaderValue)>) {
        headers.retain(|(name, _)| {
            name != header::CONTENT_LENGTH
                && name != header::TRANSFER_ENCODING
                && !(self.content_type.is_some() && name == header::CONTENT_TYPE)
        });
        headers.push((header::CONTENT_LENGTH, HeaderValue::from(self.length)));
        if let Some(content_type) = &self.content_type {
            headers.push((header::CONTENT_TYPE, content_type.clone()));
        }
    }
}

/// Abre e mede os arquivos e monta o corpo, antes de qualquer conexão.
pub(crate) async fn open(
    upload: &UploadBody,
    random: &dyn SecureRandom,
) -> Result<OpenUpload, TransportError> {
    let (segments, content_type) = match upload {
        UploadBody::File(path) => (VecDeque::from([open_file(path).await?]), None),
        UploadBody::Multipart(fields) => {
            let boundary = boundary(random, fields)?;
            let content_type =
                HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}"))
                    .map_err(|_| TransportError::invalid_request("Delimitador inválido."))?;
            (
                multipart_segments(fields, &boundary).await?,
                Some(content_type),
            )
        }
    };
    let length = segments
        .iter()
        .fold(0_u64, |total, segment| total.saturating_add(segment.len()));

    let failure = UploadFailure::default();
    let source = Arc::new(Mutex::new(Source {
        state: ReadState::Idle(Reader { segments }),
        waker: None,
    }));
    let body = RequestBody::Stream(StreamingBody {
        source: Arc::clone(&source),
        remaining: length,
        failure: failure.clone(),
    });
    Ok(OpenUpload {
        body,
        failure,
        guard: UploadGuard(source),
        length,
        content_type,
    })
}

async fn multipart_segments(
    fields: &[MultipartField],
    boundary: &str,
) -> Result<VecDeque<Segment>, TransportError> {
    // Todos os MIME são conferidos antes de abrir qualquer arquivo.
    for field in fields {
        if let MultipartField::File {
            content_type: Some(mime),
            ..
        } = field
            && !is_valid_mime(mime)
        {
            return Err(TransportError::invalid_request(
                "MIME inválido em um campo de arquivo; use o formato tipo/subtipo.",
            ));
        }
    }

    let mut segments = VecDeque::new();
    for field in fields {
        match field {
            MultipartField::Text { name, value } => {
                segments.push_back(Segment::Data(Bytes::from(format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{value}\r\n",
                    escape_name(name)
                ))));
            }
            MultipartField::File {
                name,
                path,
                file_name,
                content_type,
            } => {
                let file = open_file(path).await?;
                segments.push_back(Segment::Data(Bytes::from(format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                    escape_name(name),
                    escape_name(&sent_file_name(path, file_name.as_deref())),
                    content_type.as_deref().unwrap_or(DEFAULT_MIME),
                ))));
                segments.push_back(file);
                segments.push_back(Segment::Data(Bytes::from_static(b"\r\n")));
            }
        }
    }
    segments.push_back(Segment::Data(Bytes::from(format!("--{boundary}--\r\n"))));
    Ok(segments)
}

/// Delimitador aleatório que não aparece nos textos do formulário.
fn boundary(
    random: &dyn SecureRandom,
    fields: &[MultipartField],
) -> Result<String, TransportError> {
    loop {
        let mut bytes = [0_u8; 16];
        random.fill(&mut bytes).map_err(|_| {
            TransportError::protocol("Não foi possível gerar o delimitador do formulário.")
        })?;
        let boundary = format!("myhttp-{:032x}", u128::from_be_bytes(bytes));
        if !fields.iter().any(|field| field.mentions(&boundary)) {
            return Ok(boundary);
        }
    }
}

fn sent_file_name(path: &Path, informed: Option<&str>) -> String {
    match informed {
        Some(name) => name.to_owned(),
        None => path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

/// Mesmo escape que os navegadores aplicam a nomes em `multipart/form-data`.
fn escape_name(name: &str) -> String {
    name.replace('"', "%22")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// `tipo/subtipo` com parâmetros opcionais `nome=valor` ou `nome="valor"` (RFC 9110).
pub fn is_valid_mime(value: &str) -> bool {
    fn is_token(text: &str) -> bool {
        !text.is_empty()
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
    }
    /// Devolve o que sobra depois da aspa que fecha a string.
    fn after_quoted(text: &str) -> Option<&str> {
        let mut escaped = false;
        for (index, byte) in text.bytes().enumerate() {
            match byte {
                b'\t' | b' '..=b'~' if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => return Some(&text[index + 1..]),
                b'\t' | b' '..=b'~' => {}
                _ => return None,
            }
        }
        None
    }
    const SPACE: [char; 2] = [' ', '\t'];

    let end = value.find(';').unwrap_or(value.len());
    let (essence, mut rest) = value.split_at(end);
    let Some((kind, subtype)) = essence.trim_end_matches(SPACE).split_once('/') else {
        return false;
    };
    if !is_token(kind) || !is_token(subtype) {
        return false;
    }
    while let Some(parameter) = rest.strip_prefix(';') {
        let Some((name, value)) = parameter.trim_start_matches(SPACE).split_once('=') else {
            return false;
        };
        if !is_token(name) {
            return false;
        }
        rest = match value.strip_prefix('"') {
            Some(quoted) => match after_quoted(quoted) {
                Some(rest) => rest.trim_start_matches(SPACE),
                None => return false,
            },
            None => {
                let end = value.find(';').unwrap_or(value.len());
                let (token, rest) = value.split_at(end);
                if !is_token(token.trim_end_matches(SPACE)) {
                    return false;
                }
                rest
            }
        };
    }
    rest.is_empty()
}

async fn open_file(path: &Path) -> Result<Segment, TransportError> {
    let fail = |reason| TransportError::file(FileError::new(path, reason));
    let fail_io = |error: io::Error| {
        fail(match error.kind() {
            io::ErrorKind::NotFound => FileErrorReason::NotFound,
            io::ErrorKind::PermissionDenied => FileErrorReason::PermissionDenied,
            _ => FileErrorReason::Unreadable,
        })
    };

    // Conferido antes de abrir: abrir um FIFO bloquearia até alguém escrever nele.
    if !tokio::fs::metadata(path).await.map_err(fail_io)?.is_file() {
        return Err(fail(FileErrorReason::NotRegularFile));
    }
    let file = File::open(path).await.map_err(fail_io)?;
    let metadata = file.metadata().await.map_err(fail_io)?;
    if !metadata.is_file() {
        return Err(fail(FileErrorReason::NotRegularFile));
    }
    Ok(Segment::File {
        file,
        path: path.to_path_buf(),
        remaining: metadata.len(),
    })
}

enum Segment {
    Data(Bytes),
    File {
        file: File,
        path: PathBuf,
        /// Bytes que ainda faltam do tamanho medido na abertura.
        remaining: u64,
    },
}

impl Segment {
    fn len(&self) -> u64 {
        match self {
            Self::Data(data) => data.len() as u64,
            Self::File { remaining, .. } => *remaining,
        }
    }
}

struct Reader {
    segments: VecDeque<Segment>,
}

impl Reader {
    async fn next_chunk(&mut self) -> Result<Option<Bytes>, FileError> {
        while let Some(segment) = self.segments.front_mut() {
            let (chunk, finished) = match segment {
                Segment::Data(data) => (std::mem::take(data), true),
                Segment::File {
                    file,
                    path,
                    remaining,
                } => {
                    let fail = |reason| FileError::new(path, reason);
                    let size =
                        usize::try_from(*remaining).map_or(CHUNK_BYTES, |n| n.min(CHUNK_BYTES));
                    let mut chunk = vec![0; size];
                    if size > 0 {
                        let read = file
                            .read(&mut chunk)
                            .await
                            .map_err(|_| fail(FileErrorReason::Unreadable))?;
                        if read == 0 {
                            return Err(fail(FileErrorReason::SizeChanged));
                        }
                        chunk.truncate(read);
                        *remaining -= read as u64;
                    }
                    // O crescimento é conferido antes de entregar o último bloco: cumprido o
                    // `Content-Length`, o `hyper` não consulta mais o corpo.
                    if *remaining == 0 {
                        let extra = file
                            .read(&mut [0_u8; 1])
                            .await
                            .map_err(|_| fail(FileErrorReason::Unreadable))?;
                        if extra != 0 {
                            return Err(fail(FileErrorReason::SizeChanged));
                        }
                    }
                    (Bytes::from(chunk), *remaining == 0)
                }
            };
            if finished {
                self.segments.pop_front();
            }
            if !chunk.is_empty() {
                return Ok(Some(chunk));
            }
        }
        Ok(None)
    }
}

/// Corpo das requisições do cliente: bytes em memória ou streaming.
pub(crate) enum RequestBody {
    Full(Full<Bytes>),
    Stream(StreamingBody),
}

impl RequestBody {
    pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
        Self::Full(Full::new(Bytes::copy_from_slice(bytes)))
    }
}

type ChunkFuture = Pin<Box<dyn Future<Output = (Reader, Result<Option<Bytes>, FileError>)> + Send>>;

enum ReadState {
    Idle(Reader),
    Reading(ChunkFuture),
    /// Falhou ou foi abandonado; os arquivos já estão fechados.
    Closed,
}

/// Leitura compartilhada entre o corpo e a guarda do salto.
struct Source {
    state: ReadState,
    waker: Option<Waker>,
}

fn lock(source: &Mutex<Source>) -> MutexGuard<'_, Source> {
    source.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ao ser descartada, fecha os arquivos e abandona o que ainda não foi enviado.
///
/// Fechar aqui, e não no corpo, importa quando o servidor para de ler: o `hyper` deixa de
/// consultar o corpo e só o descartaria quando a conexão voltasse a andar.
pub(crate) struct UploadGuard(Arc<Mutex<Source>>);

impl Drop for UploadGuard {
    fn drop(&mut self) {
        let waker = {
            let mut source = lock(&self.0);
            source.state = ReadState::Closed;
            source.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

pub(crate) struct StreamingBody {
    source: Arc<Mutex<Source>>,
    remaining: u64,
    failure: UploadFailure,
}

impl StreamingBody {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, io::Error>>> {
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let mut source = lock(&self.source);
        let mut pending = match std::mem::replace(&mut source.state, ReadState::Closed) {
            ReadState::Idle(mut reader) => Box::pin(async move {
                let chunk = reader.next_chunk().await;
                (reader, chunk)
            }),
            ReadState::Reading(pending) => pending,
            ReadState::Closed => {
                return Poll::Ready(Some(Err(io::Error::other("envio abandonado"))));
            }
        };
        let Poll::Ready((reader, chunk)) = pending.as_mut().poll(cx) else {
            source.state = ReadState::Reading(pending);
            source.waker = Some(cx.waker().clone());
            return Poll::Pending;
        };
        match chunk {
            Ok(Some(chunk)) => {
                source.state = ReadState::Idle(reader);
                self.remaining = self.remaining.saturating_sub(chunk.len() as u64);
                Poll::Ready(Some(Ok(chunk)))
            }
            Ok(None) => Poll::Ready(None),
            Err(error) => {
                let message = error.to_string();
                self.failure.set(error);
                Poll::Ready(Some(Err(io::Error::other(message))))
            }
        }
    }
}

impl Body for RequestBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        match self.get_mut() {
            Self::Full(full) => Pin::new(full)
                .poll_frame(cx)
                .map_err(|never| match never {}),
            Self::Stream(stream) => stream
                .poll_chunk(cx)
                .map(|chunk| chunk.map(|chunk| chunk.map(Frame::data))),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Full(full) => full.is_end_stream(),
            Self::Stream(stream) => stream.remaining == 0,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Full(full) => full.size_hint(),
            Self::Stream(stream) => SizeHint::with_exact(stream.remaining),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU8, Ordering};

    use rustls::crypto::GetRandomFailed;

    use super::*;

    /// Preenche cada pedido com 1, 2, 3...
    #[derive(Debug)]
    struct Counter(AtomicU8);

    impl SecureRandom for Counter {
        fn fill(&self, buffer: &mut [u8]) -> Result<(), GetRandomFailed> {
            buffer.fill(self.0.fetch_add(1, Ordering::Relaxed) + 1);
            Ok(())
        }
    }

    #[test]
    fn boundary_is_regenerated_while_it_appears_in_the_form() {
        let taken = |byte: &str| format!("myhttp-{}", byte.repeat(16));
        let fields = [
            MultipartField::Text {
                name: "a".into(),
                value: format!("x--{}y", taken("01")),
            },
            MultipartField::File {
                name: "b".into(),
                path: "arquivo".into(),
                file_name: Some(taken("02")),
                content_type: None,
            },
        ];
        let chosen = boundary(&Counter(AtomicU8::new(0)), &fields).unwrap();
        assert_eq!(chosen, taken("03"));
    }

    #[test]
    fn validates_mime_types() {
        for mime in [
            "text/plain",
            "application/vnd.api+json",
            "text/plain; charset=utf-8",
            "text/plain;charset=\"utf 8\";x=\"a\\\"b;c\"",
        ] {
            assert!(is_valid_mime(mime), "recusado: {mime}");
        }
        for mime in [
            "",
            "texto",
            "text/",
            "/plain",
            " text/plain",
            "text/plain ;",
            "text/pl ain",
            "text/plain; charset",
            "text/plain; charset=",
            "text/plain; a=\"aberta",
            "text/plain\r\nX-Injetado: 1",
            "text/plain; a=\"\r\n\"",
            "text/é",
        ] {
            assert!(!is_valid_mime(mime), "aceito: {mime:?}");
        }
    }

    #[test]
    fn debug_hides_text_values() {
        let body = UploadBody::Multipart(vec![MultipartField::Text {
            name: "senha".into(),
            value: "s3gr3d0".into(),
        }]);
        let debug = format!("{body:?}");
        assert!(debug.contains("senha") && !debug.contains("s3gr3d0"));
    }
}
