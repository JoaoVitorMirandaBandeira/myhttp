//! Exportação para pasta do Git e para o Insomnia. Lê o arquivo salvo, aplica a limpeza do
//! motor e prepara o que será gravado. Rascunhos e edições não salvas não entram.

use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::{Path, PathBuf},
};

use myhttp_core::{Workspace, export_insomnia};
use myhttp_secrets::sanitize_workspace_for_export;
use serde_json::Value;

use super::Store;

/// O mesmo aviso do `myhttp-engine`, para quem exporta pela janela. Não é uma regra de limpeza:
/// o texto dos scripts, os corpos e as variáveis de nome comum continuam como estão.
pub const UNCLEANED: &str = "Não são limpos: o corpo JSON ou de texto, as variáveis de nome comum e o texto dos scripts. Revise antes de compartilhar.";

/// Subpasta criada dentro da pasta escolhida, quando ela ainda não é uma exportação.
pub const FOLDER_NAME: &str = "myhttp-colecoes";

const MANIFEST: &str = "myhttp.json";

/// Formato escolhido na janela.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Insomnia,
}

/// O que cada formato grava, já pronto.
pub enum Output {
    Folder(Workspace),
    Insomnia(Vec<u8>),
}

/// Exportação preparada, à espera da confirmação. Tudo o que for gravado está aqui: a gravação
/// não lê o arquivo de novo.
pub struct Prepared {
    /// A pasta da exportação ou o arquivo do Insomnia.
    pub target: PathBuf,
    pub output: Output,
    /// Valores sensíveis removidos da exportação, descritos pelo lugar em que estavam, sem o valor.
    pub stripped: Vec<String>,
    /// Referências ao cofre que a exportação mantém. O valor continua no cofre, não no arquivo.
    pub preserved: usize,
    /// O que o Insomnia não representa.
    pub losses: Vec<String>,
    /// A pasta escolhida já é uma exportação: a gravação troca os arquivos listados nela.
    pub updates: bool,
}

impl Prepared {
    /// Grava o que foi preparado. Uma pasta exportada sem alterações não tem nenhum arquivo trocado.
    pub fn write(&self) -> Result<(), String> {
        match &self.output {
            Output::Folder(workspace) => workspace
                .export_files(&self.target)
                .map_err(|error| error.to_string()),
            Output::Insomnia(bytes) => create_new(&self.target, bytes),
        }
    }
}

/// Lê o arquivo salvo e prepara a exportação para o destino escolhido. Pode demorar: não chame na
/// thread da interface.
pub fn prepare(saved: &Path, kind: Kind, chosen: &Path) -> Result<Prepared, String> {
    let cleaned = clean(saved)?;
    match kind {
        Kind::Folder => {
            let target = export_target(chosen);
            let updates = target.join(MANIFEST).exists();
            // Uma pasta que existe sem ser exportação não é trocada; o núcleo recusaria ao gravar.
            if target.exists() && !updates {
                return Err(format!(
                    "{} já existe e não é uma exportação do myhttp. Escolha outra pasta.",
                    target.display()
                ));
            }
            Ok(Prepared {
                updates,
                target,
                output: Output::Folder(cleaned.workspace),
                stripped: cleaned.stripped,
                preserved: cleaned.preserved,
                losses: Vec::new(),
            })
        }
        Kind::Insomnia => {
            // Falha já na prévia; a gravação também recusa, para não substituir nada.
            if chosen.exists() {
                return Err("O arquivo já existe. Escolha um arquivo novo.".to_owned());
            }
            let export = export_insomnia(&cleaned.workspace);
            let mut bytes =
                serde_json::to_vec_pretty(&export.document).map_err(|error| error.to_string())?;
            bytes.push(b'\n');
            Ok(Prepared {
                target: chosen.to_path_buf(),
                output: Output::Insomnia(bytes),
                stripped: cleaned.stripped,
                preserved: cleaned.preserved,
                losses: export.losses.iter().map(ToString::to_string).collect(),
                updates: false,
            })
        }
    }
}

/// Onde a exportação para pasta grava: a própria pasta escolhida, se já for uma exportação; senão,
/// a subpasta `FOLDER_NAME`, para não exigir um diretório que ainda não existe.
pub fn export_target(chosen: &Path) -> PathBuf {
    if chosen.join(MANIFEST).exists() {
        chosen.to_path_buf()
    } else {
        chosen.join(FOLDER_NAME)
    }
}

/// De onde a importação lê: a pasta escolhida, ou a subpasta criada pela exportação quando a
/// escolhida não é uma exportação. Sem nenhuma das duas, o erro do núcleo cita a pasta escolhida.
pub fn import_source(chosen: &Path) -> PathBuf {
    let folder = chosen.join(FOLDER_NAME);
    if !chosen.join(MANIFEST).exists() && folder.is_dir() {
        folder
    } else {
        chosen.to_path_buf()
    }
}

/// Mesmo caminho de limpeza do `myhttp-engine export-files`: os bytes do arquivo passam pela
/// limpeza do núcleo e só depois viram workspace.
struct Cleaned {
    workspace: Workspace,
    stripped: Vec<String>,
    preserved: usize,
}

fn clean(saved: &Path) -> Result<Cleaned, String> {
    let bytes = std::fs::read(saved)
        .map_err(|error| format!("Não foi possível ler {}: {error}", saved.display()))?;
    let document: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "O workspace salvo contém JSON inválido.".to_owned())?;
    let sanitized = sanitize_workspace_for_export(&document);
    let encoded = serde_json::to_vec(&sanitized.document).map_err(|error| error.to_string())?;
    let workspace = Workspace::from_json(&encoded).map_err(|error| error.to_string())?;
    // Os rótulos saem do documento limpo. Rascunhos não são exportados, então não contam.
    let stripped = sanitized
        .stripped_locations
        .iter()
        .filter_map(|location| describe(location, &sanitized.document))
        .collect();
    // As referências mantidas que contam são só as do que sai: a limpeza de novo, sem rascunhos.
    let mut exported = sanitized.document;
    if let Some(fields) = exported.as_object_mut() {
        fields.remove("drafts");
    }
    let preserved = sanitize_workspace_for_export(&exported).preserved_references;
    Ok(Cleaned {
        workspace,
        stripped,
        preserved,
    })
}

/// Escreve um arquivo novo. Um arquivo que já existe é recusado, sem substituição silenciosa.
fn create_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => {
                "O arquivo já existe. Escolha um arquivo novo.".to_owned()
            }
            _ => format!("Não foi possível criar {}: {error}", path.display()),
        })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("Não foi possível gravar {}: {error}", path.display()))
}

/// Descreve onde estava um valor removido, com os nomes do documento limpo. Só traz nomes e campos,
/// nunca o valor. Um caminho que não se reconhece vai como está, porque também não traz valor.
fn describe(location: &str, document: &Value) -> Option<String> {
    let rest = location.strip_prefix("workspace.")?;
    if rest.starts_with("drafts") {
        return None;
    }
    // `owner` é o objeto que tem o campo; `rest` é o que vem depois dele no caminho.
    let (label, owner, rest) = if let Some((index, rest)) = indexed(rest, "collections") {
        let collection = &document["collections"][index];
        let mut label = format!("Coleção \"{}\"", label_of(collection, "name", index));
        let (mut owner, mut rest) = (collection, rest);
        if let Some(after) = rest.strip_prefix('.') {
            if let Some((at, after)) = indexed(after, "requests") {
                let request = &collection["requests"][at];
                label = format!("{label}, requisição \"{}\"", label_of(request, "name", at));
                (owner, rest) = (request, after);
            } else if let Some((at, after)) = indexed(after, "folders") {
                let folder = &collection["folders"][at];
                label = format!("{label}, pasta \"{}\"", label_of(folder, "path", at));
                (owner, rest) = (folder, after);
            }
        }
        (label, owner, rest)
    } else if let Some((index, rest)) = indexed(rest, "environments") {
        let environment = &document["environments"][index];
        let label = format!("Ambiente \"{}\"", label_of(environment, "name", index));
        (label, environment, rest)
    } else {
        return Some(location.to_owned());
    };
    Some(match field(rest, owner) {
        Some(field) => format!("{label} · {field}"),
        None => label,
    })
}

/// Separa `chave[N]` do começo de `text` e devolve `N` e o que vem depois.
fn indexed<'a>(text: &'a str, key: &str) -> Option<(usize, &'a str)> {
    let rest = text.strip_prefix(key)?.strip_prefix('[')?;
    let (digits, rest) = rest.split_once(']')?;
    Some((digits.parse().ok()?, rest))
}

/// Nome de um item no documento limpo (`path` nas pastas); sem ele, o número na lista.
fn label_of(item: &Value, key: &str, index: usize) -> String {
    item[key]
        .as_str()
        .filter(|text| !text.is_empty())
        .map_or_else(|| format!("sem nome {}", index + 1), str::to_owned)
}

/// Campo em português. Nomes de variável vêm depois de `variables.` ou, nas desativadas, do
/// próprio item, e são mostrados como estão.
fn field(rest: &str, owner: &Value) -> Option<String> {
    let rest = rest.strip_prefix('.')?;
    if let Some(variable) = rest.strip_prefix("variables.") {
        return Some(format!("variável \"{variable}\""));
    }
    if let Some((index, _)) = indexed(rest, "desktop_disabled_variables") {
        let variable = &owner["desktop_disabled_variables"][index];
        let name = label_of(variable, "name", index);
        return Some(format!("variável desativada \"{name}\""));
    }
    let key = rest.split(['.', '[']).next().unwrap_or_default();
    Some(
        match key {
            "headers" => "cabeçalhos",
            "params" => "parâmetros",
            "url" => "URL",
            "body" => "corpo",
            "auth_value" => "valor de autenticação",
            "auth_name" => "nome da autenticação",
            "token" => "token",
            "password" => "senha",
            "api_key" => "chave de API",
            "upload" => "upload",
            "name" => "nome",
            "script_before" | "script_after" => "script",
            "desktop_disabled_variables" => "variável desativada",
            key => return Some(format!("campo {key}")),
        }
        .to_owned(),
    )
}

impl Store {
    /// O arquivo salvo, que é o que a exportação leva. Sem ele, não há o que exportar.
    pub fn saved_path(&self) -> Result<&Path, String> {
        if let Some(error) = &self.load_error {
            return Err(error.clone());
        }
        match &self.path {
            Some(path) if self.on_disk => Ok(path),
            Some(_) => Err("O workspace ainda não foi salvo. Salve antes de exportar.".to_owned()),
            None => Err("Sem arquivo para exportar.".to_owned()),
        }
    }
}
