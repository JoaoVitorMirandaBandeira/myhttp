//! Trechos de modelo do Insomnia. Tags `{% %}` nunca são interpretadas.

use std::sync::LazyLock;

use regex::Regex;

pub(crate) static BRACES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{([^{}]*)\}\}").expect("expressão de modelo válida"));

/// Aplica `rewrite` só fora das tags `{% %}`, copiadas como estão. Uma tag sem fechamento
/// vai até o fim do texto.
pub(crate) fn outside_tags(text: &str, mut rewrite: impl FnMut(&str) -> String) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{%") {
        output.push_str(&rewrite(&rest[..start]));
        let tag = &rest[start..];
        let end = tag.find("%}").map_or(tag.len(), |end| end + 2);
        output.push_str(&tag[..end]);
        rest = &tag[end..];
    }
    output.push_str(&rewrite(rest));
    output
}
