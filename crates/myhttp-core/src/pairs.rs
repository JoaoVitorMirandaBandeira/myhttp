//! Linhas de pares: `Nome: valor` nos cabeçalhos e `nome=valor` nos parâmetros e formulários.
//!
//! Uma linha que começa com `# ` (cerquilha e espaço) está desativada: não é enviada e as
//! variáveis dela não são resolvidas. O corpo JSON e o de texto não usam linhas de pares.

use thiserror::Error;

const DISABLED_PREFIX: &str = "# ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairLine<'a> {
    /// Posição da linha no texto, a partir de 1.
    pub number: usize,
    pub enabled: bool,
    /// Sem espaços nas pontas. Vazio quando falta o nome ou o separador.
    pub name: &'a str,
    /// Sem separador, é a linha inteira. Em cabeçalhos, os espaços iniciais não fazem parte dele.
    pub value: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PairError {
    #[error("Informe o nome.")]
    EmptyName,
    #[error("O nome não pode conter o separador.")]
    Separator,
    #[error("Nome e valor não podem ter quebra de linha nem caractere nulo.")]
    Control,
    #[error("Um item ativo não pode ter nome começado por `# `: seria lido como desativado.")]
    DisabledPrefix,
}

/// Lê as linhas não vazias, ativas e desativadas. O separador é `:` ou `=`.
pub fn read_pair_lines(text: &str, separator: char) -> impl Iterator<Item = PairLine<'_>> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(move |(index, line)| {
            let disabled = line.strip_prefix(DISABLED_PREFIX);
            let content = disabled.unwrap_or(line);
            let (name, value) = content.split_once(separator).unwrap_or(("", content));
            PairLine {
                number: index + 1,
                enabled: disabled.is_none(),
                name: name.trim(),
                value: if separator == ':' {
                    value.trim_start()
                } else {
                    value
                },
            }
        })
}

/// Escreve uma linha, sem a quebra final, que [`read_pair_lines`] lê de volta. O nome perde os
/// espaços das pontas e, em cabeçalhos, o valor perde os iniciais, como no envio.
pub fn write_pair_line(
    name: &str,
    value: &str,
    separator: char,
    enabled: bool,
) -> Result<String, PairError> {
    if [name, value]
        .iter()
        .any(|text| text.contains(['\r', '\n', '\0']))
    {
        return Err(PairError::Control);
    }
    let name = name.trim();
    if name.is_empty() {
        return Err(PairError::EmptyName);
    }
    if name.contains(separator) {
        return Err(PairError::Separator);
    }
    if enabled && name.starts_with(DISABLED_PREFIX) {
        return Err(PairError::DisabledPrefix);
    }
    let prefix = if enabled { "" } else { DISABLED_PREFIX };
    let space = if separator == ':' { " " } else { "" };
    Ok(format!("{prefix}{name}{separator}{space}{value}"))
}

pub(crate) fn is_disabled_line(line: &str) -> bool {
    line.starts_with(DISABLED_PREFIX)
}
