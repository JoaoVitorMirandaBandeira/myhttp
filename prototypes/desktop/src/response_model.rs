//! O que o painel de resposta mostra, calculado fora da thread da interface.

use std::{
    collections::BTreeSet,
    ops::Range,
    sync::{Arc, LazyLock},
};

use myhttp_core::json_path;
use myhttp_transport::inspect::{HexPreview, JsonKind, JsonLabel, hex_preview, json_tree};
use regex::Regex;
use serde_json::Value;

use crate::{
    demo::Exchange,
    json_format::readable_json,
    redaction::{Redactor, SentRequest},
    theme::{ACCENT_TEXT, DANGER, SUCCESS, WARNING},
};

/// Linhas de texto desenhadas de uma vez.
pub const ROWS_PER_BLOCK: usize = 2_000;
/// Uma linha maior que isto é dividida, para a busca alcançar um JSON minificado.
pub const MAX_ROW_BYTES: usize = 1_000;
pub const MAX_MATCHES: usize = 1_000;
pub const MAX_TREE_ROWS: usize = 1_000;
pub const MAX_HEX_BYTES: usize = 32_000;
/// Linhas do Formatado, da resposta inteira ou de um trecho escolhido pelo filtro.
pub const MAX_FORMATTED_LINES: usize = 2_000;
const MAX_LABEL_CHARS: usize = 80;

#[derive(Debug, PartialEq, Eq)]
pub struct TextRow {
    pub range: Range<usize>,
    /// Ausente na continuação de uma linha dividida.
    pub number: Option<usize>,
}

pub fn text_rows(text: &str) -> Vec<TextRow> {
    let mut rows = Vec::new();
    let mut start = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let content = line.trim_end_matches(['\n', '\r']).len();
        let mut offset = 0;
        loop {
            let end = if content - offset > MAX_ROW_BYTES {
                line.floor_char_boundary(offset + MAX_ROW_BYTES)
            } else {
                content
            };
            rows.push(TextRow {
                range: start + offset..start + end,
                number: (offset == 0).then_some(index + 1),
            });
            offset = end;
            if offset >= content {
                break;
            }
        }
        start += line.len();
    }
    rows
}

/// Cores da sintaxe JSON no texto inteiro, sem depender de como as linhas são cortadas.
pub fn json_colors(text: &str) -> Vec<(Range<usize>, u32)> {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"("(?:[^"\\]|\\.)*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false|null)\b"#).unwrap()
    });
    TOKENS
        .captures_iter(text)
        .map(|capture| {
            if let Some(string) = capture.get(1) {
                (
                    string.range(),
                    if capture.get(2).is_some() {
                        ACCENT_TEXT
                    } else {
                        SUCCESS
                    },
                )
            } else if let Some(number) = capture.get(3) {
                (number.range(), WARNING)
            } else {
                (capture.get(4).unwrap().range(), DANGER)
            }
        })
        .collect()
}

/// Cores já relativas a cada linha, recortadas do cálculo único sobre o texto inteiro.
fn row_colors(text: &str, rows: &[TextRow]) -> Vec<Vec<(Range<usize>, u32)>> {
    let colors = json_colors(text);
    let mut at = 0;
    rows.iter()
        .map(|row| {
            while at < colors.len() && colors[at].0.end <= row.range.start {
                at += 1;
            }
            let mut result = Vec::new();
            let mut index = at;
            while index < colors.len() && colors[index].0.start < row.range.end {
                let (range, color) = &colors[index];
                let start = range.start.max(row.range.start);
                let end = range.end.min(row.range.end);
                if start < end {
                    result.push((start - row.range.start..end - row.range.start, *color));
                }
                index += 1;
            }
            result
        })
        .collect()
}

/// Linha que contém o byte `offset`.
pub fn row_of(rows: &[TextRow], offset: usize) -> usize {
    rows.partition_point(|row| row.range.start <= offset)
        .saturating_sub(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    None,
    Match,
    Current,
}

/// Junta as cores da sintaxe com as ocorrências da busca de uma linha, em intervalos sem
/// sobreposição e relativos à linha. A busca aceita sobreposições; o texto desenhado, não.
pub fn row_highlights(
    row: &Range<usize>,
    colors: &[(Range<usize>, u32)],
    matches: &[Range<usize>],
    current: usize,
) -> Vec<(Range<usize>, Option<u32>, Mark)> {
    let first = matches.partition_point(|found| found.end <= row.start);
    let marks: Vec<(Range<usize>, bool)> = matches
        .iter()
        .enumerate()
        .skip(first)
        .take_while(|(_, found)| found.start < row.end)
        .map(|(index, found)| {
            (
                found.start.max(row.start) - row.start..found.end.min(row.end) - row.start,
                index == current,
            )
        })
        .collect();
    let bounds: BTreeSet<usize> = colors
        .iter()
        .map(|(range, _)| range)
        .chain(marks.iter().map(|(range, _)| range))
        .flat_map(|range| [range.start, range.end])
        .collect();
    let bounds: Vec<usize> = bounds.into_iter().collect();
    bounds
        .windows(2)
        .filter_map(|pair| {
            let (start, end) = (pair[0], pair[1]);
            let covers = |range: &Range<usize>| range.start <= start && end <= range.end;
            let color = colors
                .iter()
                .find(|(range, _)| covers(range))
                .map(|(_, color)| *color);
            let mut mark = Mark::None;
            for (range, is_current) in &marks {
                if covers(range) {
                    if *is_current {
                        mark = Mark::Current;
                        break;
                    }
                    mark = Mark::Match;
                }
            }
            (color.is_some() || mark != Mark::None).then_some((start..end, color, mark))
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub depth: usize,
    pub label: String,
    pub summary: String,
    pub child_count: usize,
    pub pointer: String,
    /// Caminho que o filtro aceita, como `$.itens[0].id`. Ausente se a chave não cabe nele.
    pub path: Option<String>,
}

#[derive(Debug, Default)]
pub struct Tree {
    pub rows: Vec<TreeRow>,
    pub clipped: bool,
}

/// Um JSON lido de duas formas. `value` dá a estrutura da Árvore. `written` tem cada número como
/// texto, com a escrita da resposta: `Value` perderia `1E5` e os inteiros longos.
pub struct JsonDoc {
    pub value: Value,
    written: Value,
}

impl JsonDoc {
    /// `None` se `text` não é um JSON que `Value` aceita.
    pub fn parse(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let written: Value = serde_json::from_str(&quote_numbers(text)).ok()?;
        Some(Self { value, written })
    }
}

/// O JSON válido com cada número fora de strings entre aspas: `1E5` vira `"1E5"`. As strings não
/// mudam: são puladas inteiras, e as aspas de dentro são reconhecidas pelas barras antes delas.
fn quote_numbers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 64);
    // Começo do trecho ainda não copiado.
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = at;
                while at < bytes.len()
                    && matches!(bytes[at], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                {
                    at += 1;
                }
                // Os limites são bytes ASCII, então cortam o texto em fronteira de caractere.
                out.push_str(&text[copied..start]);
                out.push('"');
                out.push_str(&text[start..at]);
                out.push('"');
                copied = at;
            }
            _ => at += 1,
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Árvore de `doc`. `base` é o caminho da raiz: `$` para a resposta inteira, ou o do trecho, para
/// que o caminho copiado de cada item continue absoluto.
pub fn tree_rows(doc: &JsonDoc, collapsed: &BTreeSet<String>, base: &str) -> Tree {
    let tree = json_tree(&doc.value, collapsed, MAX_TREE_ROWS);
    // Em pré-ordem, a linha de cada profundidade é o último pai visto nela.
    let mut parents: Vec<Option<String>> = Vec::new();
    let rows = tree
        .rows
        .into_iter()
        .map(|row| {
            parents.truncate(row.depth);
            let parent = match row.depth {
                0 => Some(base.to_owned()),
                depth => parents.get(depth - 1).cloned().flatten(),
            };
            let path = parent.and_then(|parent| child_path(&parent, row.label));
            parents.push(path.clone());
            // O número sai como foi escrito, e não como `f64`.
            let summary = match (row.kind, doc.written.pointer(&row.pointer)) {
                (JsonKind::Number, Some(Value::String(written))) => written.clone(),
                _ => row.summary,
            };
            TreeRow {
                depth: row.depth,
                label: match row.label {
                    JsonLabel::Root => "raiz".to_owned(),
                    JsonLabel::Index(index) => format!("[{index}]"),
                    JsonLabel::Key(key) => match key.char_indices().nth(MAX_LABEL_CHARS) {
                        Some((end, _)) => format!("{}…", &key[..end]),
                        None => key.to_owned(),
                    },
                },
                summary,
                child_count: row.child_count,
                pointer: row.pointer,
                path,
            }
        })
        .collect();
    Tree {
        clipped: tree.clipped,
        rows,
    }
}

/// Caminho de um filho, no formato que `json_path::parse` aceita. Chave vazia, ou com `.`, `[`
/// ou `]`, não tem como ser escrita nele.
fn child_path(parent: &str, label: JsonLabel<'_>) -> Option<String> {
    match label {
        JsonLabel::Root => Some(parent.to_owned()),
        JsonLabel::Index(index) => Some(format!("{parent}[{index}]")),
        JsonLabel::Key(key) if key.is_empty() || key.contains(['.', '[', ']']) => None,
        JsonLabel::Key(key) => Some(format!("{parent}.{key}")),
    }
}

/// O caminho que o campo aceita, com `$` ou sem ele: `itens[0].id` e `.itens[0].id` viram
/// `$.itens[0].id`. Só o começo é aparado: uma chave pode terminar em espaço.
pub fn normalize_path(query: &str) -> String {
    let query = query.trim_start();
    if query.starts_with('$') {
        query.to_owned()
    } else if query.starts_with(['.', '[']) {
        format!("${query}")
    } else {
        format!("$.{query}")
    }
}

/// O trecho do corpo que um caminho alcança, com o texto cru e o Formatado, linhas e cores de cada um.
pub struct FilteredBody {
    /// O caminho já com `$`, para mostrar e copiar.
    pub path: String,
    pub original: String,
    pub formatted: String,
    pub original_rows: Vec<TextRow>,
    pub formatted_rows: Vec<TextRow>,
    pub original_colors: Vec<Vec<(Range<usize>, u32)>>,
    pub formatted_colors: Vec<Vec<(Range<usize>, u32)>>,
    /// O Formatado do trecho passou de `MAX_FORMATTED_LINES` linhas e foi cortado.
    pub clipped: bool,
}

/// O Formatado de `raw`, um JSON que `serde_json` aceita: 4 espaços de indentação, textos legíveis
/// (`ç` e não `\u00e7`), e números, chaves repetidas e ordem como estão no texto. No máximo
/// `MAX_FORMATTED_LINES` linhas; o booleano diz se houve corte. É o mesmo caminho para a resposta
/// inteira e para o trecho do filtro.
pub fn formatted_view(raw: &str) -> (String, bool) {
    let mut formatted = readable_json(raw).unwrap_or_else(|| raw.to_owned());
    match formatted
        .match_indices('\n')
        .nth(MAX_FORMATTED_LINES - 1)
        .map(|(offset, _)| offset)
    {
        Some(offset) => {
            formatted.truncate(offset);
            (formatted, true)
        }
        None => (formatted, false),
    }
}

impl FilteredBody {
    /// `raw` é o trecho exato do corpo: o Formatado sai dele, então números não mudam de escrita.
    fn new(path: String, raw: &str) -> Self {
        let (formatted, clipped) = formatted_view(raw);
        let original_rows = text_rows(raw);
        let formatted_rows = text_rows(&formatted);
        let original_colors = row_colors(raw, &original_rows);
        let formatted_colors = row_colors(&formatted, &formatted_rows);
        Self {
            path,
            original: raw.to_owned(),
            formatted,
            original_rows,
            formatted_rows,
            original_colors,
            formatted_colors,
            clipped,
        }
    }

    /// Se é o mesmo trecho: o mesmo caminho e o mesmo texto cru.
    pub fn same_as(&self, other: &FilteredBody) -> bool {
        self.path == other.path && self.original == other.original
    }
}

/// O trecho escolhido com o que a Árvore precisa dele: o valor e as linhas, com a raiz no caminho do trecho.
pub struct Picked {
    pub body: FilteredBody,
    pub json: Arc<JsonDoc>,
    pub tree: Tree,
}

/// Escolhe, em `original` (JSON válido), o trecho que `query` alcança. Erro: caminho inválido ou
/// sem valor, com a mensagem que a janela mostra.
pub fn pick(original: &str, query: &str) -> Result<Picked, String> {
    let path = normalize_path(query);
    let segments = json_path::parse(&path).ok_or_else(|| {
        "Caminho inválido. Use, por exemplo, $.itens[0].id ou itens[0].id.".to_owned()
    })?;
    let raw = json_path::find_raw(original, &segments)
        .ok_or_else(|| format!("Nenhum valor em {path}."))?;
    let doc =
        JsonDoc::parse(raw).ok_or_else(|| "Não foi possível ler o trecho como JSON.".to_owned())?;
    let tree = tree_rows(&doc, &BTreeSet::new(), &path);
    Ok(Picked {
        body: FilteredBody::new(path, raw),
        json: Arc::new(doc),
        tree,
    })
}

/// Tudo o que se calcula uma vez, quando a resposta chega.
pub struct Prepared {
    pub original_rows: Vec<TextRow>,
    pub formatted_rows: Vec<TextRow>,
    /// Cores JSON de cada linha, relativas ao início dela.
    pub original_colors: Vec<Vec<(Range<usize>, u32)>>,
    pub formatted_colors: Vec<Vec<(Range<usize>, u32)>>,
    /// Só quando o corpo inteiro é um JSON que cabe na prévia.
    pub json: Option<JsonDoc>,
    pub tree: Tree,
    pub hex: HexPreview,
    pub sent: SentRequest,
    pub final_url: Option<String>,
    pub redirects: Vec<String>,
    /// Resposta de GraphQL com status 200 e `errors` na raiz: o erro está no corpo.
    pub graphql_errors: bool,
    /// Resposta reaberta do histórico: primeiro byte, cabeçalhos e corpo enviados não foram guardados.
    pub from_history: bool,
}

impl Prepared {
    /// `graphql` diz se a requisição enviada era GraphQL, e não o que a janela mostra agora.
    pub fn new(exchange: &Exchange, sent: SentRequest, redactor: &Redactor, graphql: bool) -> Self {
        let json = (exchange.is_json && !exchange.is_binary)
            .then(|| JsonDoc::parse(&exchange.original))
            .flatten();
        let graphql_errors = graphql && has_graphql_errors(exchange.status, json.as_ref());
        let tree = json
            .as_ref()
            .map(|doc| tree_rows(doc, &BTreeSet::new(), "$"))
            .unwrap_or_default();
        // O corpo inteiro entra: é o que faz `clipped` dizer a verdade.
        let hex = if exchange.is_binary {
            hex_preview(exchange.body(), MAX_HEX_BYTES)
        } else {
            hex_preview(&[], 0)
        };
        let transport = &exchange.transport;
        let original_rows = text_rows(&exchange.original);
        let formatted_rows = text_rows(&exchange.formatted);
        let (original_colors, formatted_colors) = if exchange.is_json {
            (
                row_colors(&exchange.original, &original_rows),
                row_colors(&exchange.formatted, &formatted_rows),
            )
        } else {
            (
                vec![Vec::new(); original_rows.len()],
                vec![Vec::new(); formatted_rows.len()],
            )
        };
        Self {
            original_rows,
            formatted_rows,
            original_colors,
            formatted_colors,
            json,
            tree,
            hex,
            sent,
            final_url: Some(redactor.url(&transport.final_url)),
            redirects: transport
                .redirects
                .iter()
                .map(|hop| {
                    let target = url::Url::parse(&hop.target_url)
                        .map_or_else(|_| "destino ilegível".to_owned(), |url| redactor.url(&url));
                    format!("{} → {target}", hop.status)
                })
                .collect(),
            graphql_errors,
            from_history: false,
        }
    }
}

/// O GraphQL responde com HTTP 200 quando a consulta falha: o erro vem em `errors` na raiz.
fn has_graphql_errors(status: u16, json: Option<&JsonDoc>) -> bool {
    status == 200
        && json
            .and_then(|doc| doc.value.get("errors"))
            .and_then(Value::as_array)
            .is_some_and(|errors| !errors.is_empty())
}

/// Nomes de cabeçalho recebidos mais de uma vez, com os valores na ordem.
pub fn repeated_headers(headers: &[(String, String)]) -> Vec<(String, Vec<&str>)> {
    let mut groups: Vec<(String, Vec<&str>)> = Vec::new();
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        match groups.iter_mut().find(|(other, _)| *other == name) {
            Some((_, values)) => values.push(value),
            None => groups.push((name, vec![value])),
        }
    }
    groups.retain(|(_, values)| values.len() > 1);
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use myhttp_transport::inspect::search_text;

    fn slices<'a>(text: &'a str, rows: &[TextRow]) -> Vec<(&'a str, Option<usize>)> {
        rows.iter()
            .map(|row| (&text[row.range.clone()], row.number))
            .collect()
    }

    #[test]
    fn graphql_errors_need_status_200_and_a_non_empty_errors_list() {
        let doc = |value: Value| JsonDoc::parse(&value.to_string()).unwrap();
        let with_errors = doc(serde_json::json!({"data": null, "errors": [{"message": "x"}]}));
        let empty = doc(serde_json::json!({"data": {"a": 1}, "errors": []}));
        let nested = doc(serde_json::json!({"data": {"errors": [1]}}));
        assert!(has_graphql_errors(200, Some(&with_errors)));
        assert!(!has_graphql_errors(400, Some(&with_errors)));
        assert!(!has_graphql_errors(200, Some(&empty)));
        assert!(!has_graphql_errors(200, Some(&nested)));
        assert!(!has_graphql_errors(200, None));
    }

    #[test]
    fn rows_keep_line_numbers_and_split_long_lines_between_characters() {
        let text = "a\r\n\nfim";
        assert_eq!(
            slices(text, &text_rows(text)),
            [("a", Some(1)), ("", Some(2)), ("fim", Some(3))]
        );
        assert!(text_rows("").is_empty());

        let text = format!("x{}\ny", "é".repeat(MAX_ROW_BYTES));
        let rows = text_rows(&text);
        assert_eq!(
            rows.iter().map(|row| row.number).collect::<Vec<_>>(),
            [Some(1), None, None, Some(2)]
        );
        let first_line: String = rows[..3].iter().map(|r| &text[r.range.clone()]).collect();
        assert_eq!(first_line, text.lines().next().unwrap());
        assert_eq!(row_of(&rows, 0), 0);
        assert_eq!(row_of(&rows, rows[1].range.start), 1);
        assert_eq!(row_of(&rows, text.len() - 1), 3);
    }

    #[test]
    fn highlights_never_overlap_and_cross_rows() {
        let text = "ééé\néé";
        let rows = text_rows(text);
        let matches = search_text(text, "éé", 10).ranges;
        assert_eq!(matches.len(), 3);
        let first = row_highlights(&rows[0].range, &[(2..4, 7)], &matches, 1);
        assert_eq!(
            first,
            [
                (0..2, None, Mark::Match),
                (2..4, Some(7), Mark::Current),
                (4..6, None, Mark::Current),
            ]
        );
        assert_eq!(
            row_highlights(&rows[1].range, &[], &matches, 2),
            [(0..4, None, Mark::Current)]
        );

        let crossing = 2..6;
        let matches = [crossing];
        assert_eq!(
            row_highlights(&(0..4), &[], &matches, 0),
            [(2..4, None, Mark::Current)]
        );
        assert_eq!(
            row_highlights(&(4..8), &[], &matches, 0),
            [(0..2, None, Mark::Current)]
        );
    }

    #[test]
    fn tree_rows_own_their_text_and_shorten_long_keys() {
        let key = "k".repeat(MAX_LABEL_CHARS + 1);
        let value = serde_json::json!({ (key): [1] });
        let doc = JsonDoc::parse(&value.to_string()).unwrap();
        let tree = tree_rows(&doc, &BTreeSet::new(), "$");
        assert_eq!(tree.rows.len(), 3);
        assert_eq!(tree.rows[0].label, "raiz");
        assert_eq!(tree.rows[1].label.chars().count(), MAX_LABEL_CHARS + 1);
        assert_eq!(tree.rows[2].label, "[0]");
        let collapsed = BTreeSet::from([tree.rows[1].pointer.clone()]);
        assert_eq!(tree_rows(&doc, &collapsed, "$").rows.len(), 2);
    }

    #[test]
    fn json_colors_cross_long_line_cuts_without_changing() {
        // Linha minificada com mais de 3000 bytes: o corte em 1000 cai no meio de um escape
        // `\"` e o `:` de `"chave"` fica no pedaço seguinte ao da chave.
        let mut text = String::from("{\"a\":\"");
        text.push_str(&"x".repeat(993));
        text.push_str("\\\"");
        text.push_str(&"y".repeat(990));
        text.push_str("\",\"chave\":\"valor\",\"idade\":42,\"ok\":true,\"resto\":\"");
        text.push_str(&"z".repeat(2000));
        text.push_str("\"}");
        assert!(text.len() > 3000);

        let rows = text_rows(&text);
        let colors = row_colors(&text, &rows);
        let full = json_colors(&text);

        let mut expected = vec![None; text.len()];
        for (range, color) in &full {
            expected[range.clone()].fill(Some(*color));
        }
        let mut painted = vec![None; text.len()];
        for (row, row_colors) in rows.iter().zip(&colors) {
            for (range, color) in row_colors {
                let start = row.range.start + range.start;
                let end = row.range.start + range.end;
                painted[start..end].fill(Some(*color));
            }
        }
        assert_eq!(painted, expected);

        let color_at = |offset: usize| {
            let index = row_of(&rows, offset);
            let local = offset - rows[index].range.start;
            colors[index]
                .iter()
                .find(|(range, _)| range.contains(&local))
                .map(|(_, color)| *color)
        };
        let chave = text.find("\"chave\"").unwrap();
        assert_eq!(color_at(chave), Some(ACCENT_TEXT));
        assert_eq!(color_at(chave + 6), Some(ACCENT_TEXT));
        assert_ne!(row_of(&rows, chave + 6), row_of(&rows, chave + 7));
        let idade = text.find("\"idade\"").unwrap();
        assert_eq!(color_at(idade), Some(ACCENT_TEXT));
        assert_eq!(color_at(text.find("42").unwrap()), Some(WARNING));
        assert_eq!(color_at(text.find("true").unwrap()), Some(DANGER));
    }

    #[test]
    fn repeated_headers_are_grouped_regardless_of_case() {
        let headers: Vec<(String, String)> = [("Set-Cookie", "a"), ("x", "1"), ("set-cookie", "b")]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into();
        assert_eq!(
            repeated_headers(&headers),
            [("set-cookie".to_owned(), vec!["a", "b"])]
        );
    }

    #[test]
    fn tree_paths_lead_to_the_same_value_and_skip_keys_without_a_spelling() {
        let text = r#"{"itens":[{"id":1,"0":2,"a.b":{"c":3},"":4,"t~/":6,"a ":7}],"k":"v"}"#;
        let doc = JsonDoc::parse(text).unwrap();
        let tree = tree_rows(&doc, &BTreeSet::new(), "$");
        let paths: Vec<Option<&str>> = tree.rows.iter().map(|row| row.path.as_deref()).collect();
        assert_eq!(
            paths,
            [
                Some("$"),
                Some("$.itens"),
                Some("$.itens[0]"),
                Some("$.itens[0].id"),
                Some("$.itens[0].0"),
                None,
                None,
                None,
                Some("$.itens[0].t~/"),
                Some("$.itens[0].a "),
                Some("$.k"),
            ]
        );
        // Colar o caminho no campo acha o mesmo valor, inclusive com a chave que termina em espaço.
        for row in &tree.rows {
            if let Some(path) = &row.path {
                let picked = pick(text, path).unwrap();
                let found: Value = serde_json::from_str(&picked.body.original).unwrap();
                assert_eq!(&found, doc.value.pointer(&row.pointer).unwrap(), "{path}");
            }
        }
    }

    #[test]
    fn arvore_do_trecho_tem_caminhos_absolutos() {
        let text = r#"{"itens":[{"id":7,"nome":"x"}]}"#;
        let picked = pick(text, "$.itens[0]").unwrap();
        let paths: Vec<Option<&str>> = picked
            .tree
            .rows
            .iter()
            .map(|row| row.path.as_deref())
            .collect();
        assert_eq!(
            paths,
            [
                Some("$.itens[0]"),
                Some("$.itens[0].id"),
                Some("$.itens[0].nome"),
            ]
        );
        assert_eq!(pick(text, "$.itens[0].id").unwrap().body.original, "7");
    }

    #[test]
    fn pick_keeps_numbers_as_written() {
        let text = r#"{"itens":[{"id":123456789012345678901234567890,"taxa":1E5}],"outro":true}"#;
        let body = pick(text, "itens[0]").unwrap().body;
        assert_eq!(body.path, "$.itens[0]");
        assert_eq!(
            body.original,
            r#"{"id":123456789012345678901234567890,"taxa":1E5}"#
        );
        assert!(body.formatted.contains("123456789012345678901234567890"));
        assert!(body.formatted.contains("1E5"));
        assert!(!body.clipped);

        let body = pick(text, "$.itens[0].id").unwrap().body;
        assert_eq!(body.formatted, "123456789012345678901234567890");
        assert_eq!(body.formatted_rows.len(), 1);
    }

    #[test]
    fn pick_explains_invalid_and_missing_paths() {
        let text = r#"{"itens":[1]}"#;
        assert!(matches!(
            pick(text, "itens["),
            Err(message) if message.starts_with("Caminho inválido")
        ));
        assert!(matches!(
            pick(text, "itens[9]"),
            Err(message) if message == "Nenhum valor em $.itens[9]."
        ));
        let whole = pick(text, "$").unwrap().body;
        assert_eq!(whole.formatted, "{\n    \"itens\": [\n        1\n    ]\n}");
    }

    #[test]
    fn trecho_pequeno_de_resposta_grande_nao_ganha_aviso_de_corte() {
        let big: Vec<u32> = (0..3_000).collect();
        let text = format!(
            r#"{{"grande":{},"pequeno":{{"a":1}}}}"#,
            serde_json::to_string(&big).unwrap()
        );
        let small = pick(&text, "pequeno").unwrap().body;
        assert!(!small.clipped);
        assert_eq!(small.formatted.lines().count(), 3);

        let whole = pick(&text, "$").unwrap().body;
        assert!(whole.clipped);
        assert_eq!(whole.formatted.lines().count(), MAX_FORMATTED_LINES);
    }

    #[test]
    fn caminho_sem_dolar_ganha_o_dolar() {
        assert_eq!(normalize_path("itens[0].id"), "$.itens[0].id");
        assert_eq!(normalize_path("[0].id"), "$[0].id");
        assert_eq!(normalize_path(".itens[0].id"), "$.itens[0].id");
        assert_eq!(normalize_path("  $.a"), "$.a");
        // Só o começo é aparado: a chave `a ` continua com o espaço.
        assert_eq!(normalize_path("$.a "), "$.a ");
        assert_eq!(normalize_path("$"), "$");
    }

    #[test]
    fn formatado_mantem_numeros_chaves_repetidas_e_ordem() {
        let text = r#"{"b":123456789012345678901234567890,"a":1E5,"b":[-0.50]}"#;
        assert_eq!(
            formatted_view(text),
            (
                "{\n    \"b\": 123456789012345678901234567890,\n    \"a\": 1E5,\n    \"b\": [\n        -0.50\n    ]\n}"
                    .to_owned(),
                false
            )
        );
    }

    #[test]
    fn arvore_mostra_numeros_como_escritos() {
        let text = r#"{"grande":123456789012345678901234567890,"taxa":1E5,"neg":-0.0,"s":"1E5"}"#;
        let doc = JsonDoc::parse(text).unwrap();
        let tree = tree_rows(&doc, &BTreeSet::new(), "$");
        let summary = |label: &str| {
            tree.rows
                .iter()
                .find(|row| row.label == label)
                .unwrap()
                .summary
                .clone()
        };
        assert_eq!(summary("grande"), "123456789012345678901234567890");
        assert_eq!(summary("taxa"), "1E5");
        assert_eq!(summary("neg"), "-0.0");
        assert_eq!(summary("s"), "\"1E5\"");

        // O trecho escolhido pelo filtro usa a mesma leitura.
        let text = r#"{"itens":[{"id":123456789012345678901234567890,"taxa":1E5}]}"#;
        let picked = pick(text, "itens[0]").unwrap();
        let summary = |label: &str| {
            picked
                .tree
                .rows
                .iter()
                .find(|row| row.label == label)
                .unwrap()
                .summary
                .clone()
        };
        assert_eq!(summary("id"), "123456789012345678901234567890");
        assert_eq!(summary("taxa"), "1E5");
    }

    #[test]
    fn quote_numbers_quotes_only_numbers_outside_strings() {
        let text = r#"{"a\"1\"":"x 2","n":-0.5e+3,"m":[1E5,true,null]}"#;
        assert_eq!(
            quote_numbers(text),
            r#"{"a\"1\"":"x 2","n":"-0.5e+3","m":["1E5",true,null]}"#
        );
    }

    #[test]
    fn chave_com_colchete_ou_ponto_nao_ganha_caminho_copiavel() {
        let text = r#"{"a[0]":1,"b]":2,"c.d":3,"ok":4}"#;
        let doc = JsonDoc::parse(text).unwrap();
        let tree = tree_rows(&doc, &BTreeSet::new(), "$");
        let path = |label: &str| {
            tree.rows
                .iter()
                .find(|row| row.label == label)
                .unwrap()
                .path
                .clone()
        };
        assert_eq!(path("a[0]"), None);
        assert_eq!(path("b]"), None);
        assert_eq!(path("c.d"), None);
        assert_eq!(path("ok"), Some("$.ok".to_owned()));
    }

    #[test]
    fn texto_legivel_no_formatado_da_arvore_e_da_busca() {
        let text = r#"{"itens":[{"nome":"Ana \u00e7\u00e3o"}],"ok":"\u00e7"}"#;
        let picked = pick(text, "itens[0]").unwrap();
        // O Original continua como escrito; o Formatado e a Árvore mostram o texto.
        assert!(picked.body.original.contains(r"\u00e7"));
        assert_eq!(picked.body.formatted, "{\n    \"nome\": \"Ana ção\"\n}");
        let summary = picked
            .tree
            .rows
            .iter()
            .find(|row| row.label == "nome")
            .unwrap()
            .summary
            .clone();
        assert_eq!(summary, "\"Ana ção\"");
        assert_eq!(search_text(&picked.body.formatted, "ç", 10).ranges.len(), 1);

        // Um trecho que é só uma string.
        let string = pick(text, "ok").unwrap();
        assert_eq!(string.body.formatted, "\"ç\"");
        assert_eq!(string.tree.rows[0].summary, "\"ç\"");
    }

    #[test]
    fn mesmo_trecho_so_e_o_mesmo_caminho_e_texto() {
        let text = r#"{"a":{"b":1},"c":2}"#;
        let first = pick(text, "a").unwrap().body;
        assert!(first.same_as(&pick(text, "$.a").unwrap().body));
        assert!(!first.same_as(&pick(text, "c").unwrap().body));
    }
}
