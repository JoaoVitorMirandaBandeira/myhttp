//! Corpos de resposta guardados ao lado do arquivo do histórico, um arquivo por envio.
//!
//! Ficam fora do arquivo principal, que é regravado inteiro a cada envio. Toda mudança acontece
//! sob o bloqueio desse arquivo, e a varredura de `file::update` apaga o que nenhuma entrada
//! guardada referencia: apagado, retirado pela retenção ou pelo limite, temporário ou sobra de
//! queda no meio de uma gravação.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use myhttp_secrets::Redactor;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

/// Corpo guardado por resposta, já descomprimido pelo transporte. Maior que isto, nada é guardado.
pub const MAX_BODY_BYTES: usize = 512 * 1024;
/// Soma dos corpos guardados. Passando disso, saem os corpos mais antigos; as entradas ficam.
pub const MAX_TOTAL_BYTES: u64 = 50 * 1024 * 1024;
/// Cabeçalhos guardados com o corpo, antes da máscara.
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Estado do corpo de um envio. Ausente quando o envio não recebeu resposta ou a opção estava
/// desligada, e aí o item aparece como antes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyState {
    /// No arquivo ao lado. `bytes` conta no limite total.
    Saved { bytes: u64 },
    /// Maior que `MAX_BODY_BYTES`, ou cabeçalhos grandes demais.
    TooLarge,
    /// Não é texto: tem bytes que não são UTF-8 ou caracteres de controle.
    Binary,
    /// Saiu para caber no limite total. A entrada continua listada.
    Evicted,
    /// Falha de E/S ao gravar. O envio foi registrado sem o corpo.
    Failed,
}

/// Resposta guardada: status, cabeçalhos com a máscara do histórico e o corpo como recebido.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

// O corpo pode ter dados sensíveis: fica de fora do `Debug`.
impl fmt::Debug for SavedResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SavedResponse")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// Cópia da resposta recebida, feita fora do bloqueio do arquivo. O corpo vem cortado logo depois
/// do limite, para não copiar um corpo inteiro só para descartá-lo.
#[derive(Clone)]
pub struct ResponseCopy {
    status: u16,
    headers: Vec<(String, String)>,
    /// Até um byte além do limite: basta para saber que ele foi passado.
    body: Vec<u8>,
    body_len: u64,
}

impl ResponseCopy {
    pub fn new(status: u16, headers: &[(String, String)], body: &[u8]) -> Self {
        let kept = body.len().min(MAX_BODY_BYTES + 1);
        Self {
            status,
            headers: headers.to_vec(),
            body: body[..kept].to_vec(),
            body_len: body.len() as u64,
        }
    }
}

/// Resposta pronta para gravar, ou o motivo de não gravar. Cabeçalhos já mascarados.
pub(crate) fn prepare(copy: ResponseCopy, redactor: &Redactor) -> Result<SavedResponse, BodyState> {
    let header_bytes: usize = copy
        .headers
        .iter()
        .map(|(name, value)| name.len() + value.len())
        .sum();
    if copy.body_len > MAX_BODY_BYTES as u64 || header_bytes > MAX_HEADER_BYTES {
        return Err(BodyState::TooLarge);
    }
    // Mesma regra da prévia: um caractere de controle que não seja quebra ou tabulação é binário.
    let body = std::str::from_utf8(&copy.body)
        .ok()
        .filter(|text| {
            !text
                .chars()
                .any(|ch| (ch as u32) < 32 && !matches!(ch, '\n' | '\r' | '\t' | '\x0c'))
        })
        .ok_or(BodyState::Binary)?;
    Ok(SavedResponse {
        status: copy.status,
        headers: redactor.redact_headers(&copy.headers),
        body: body.to_owned(),
    })
}

/// Pasta dos corpos, ao lado do arquivo do histórico já resolvido.
pub(crate) fn dir_of(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".respostas");
    target.with_file_name(name)
}

fn file_name(id: u64) -> String {
    format!("{id}.json")
}

/// O ID de um nome `<id>.json`, só na forma que `file_name` escreve. Zeros à esquerda, sinal ou
/// outra extensão não são corpo nosso, e a varredura os apaga.
fn canonical_id(name: &str) -> Option<u64> {
    let digits = name.strip_suffix(".json")?;
    let canonical = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'));
    canonical.then(|| digits.parse().ok()).flatten()
}

/// Grava o corpo de uma entrada. Temporário dentro da pasta, com `0600`, para que o `rename` seja
/// atômico e nada de sobra apareça com outro nome.
pub(crate) fn write(dir: &Path, id: u64, saved: &SavedResponse) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let mut temporary = NamedTempFile::new_in(dir)?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer(temporary.as_file_mut(), saved).map_err(io::Error::other)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(dir.join(file_name(id)))
        .map_err(|error| error.error)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

/// Lê o corpo de uma entrada. Ausente devolve `None`. Sem citar o conteúdo nos erros.
pub(crate) fn read(dir: &Path, id: u64) -> io::Result<Option<SavedResponse>> {
    match fs::read(dir.join(file_name(id))) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "corpo guardado ilegível")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Apaga o que não é o corpo de uma entrada guardada. Não segue links: um link ou uma pasta
/// estranha sai como está, sem mexer no que ela aponta.
pub(crate) fn sweep(dir: &Path, keep: &HashSet<u64>) -> io::Result<()> {
    // Algo que não é pasta no lugar dela não é nosso para apagar, e não pode travar as gravações.
    match fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let listing = fs::read_dir(dir)?;
    for entry in listing {
        let entry = entry?;
        let name = entry.file_name();
        let wanted = name
            .to_str()
            .and_then(canonical_id)
            .is_some_and(|id| keep.contains(&id));
        if wanted {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    // Sem nada dentro, a pasta também sai. Se sobrou algo, o erro não importa: a próxima varredura tenta.
    let _ = fs::remove_dir(dir);
    Ok(())
}
