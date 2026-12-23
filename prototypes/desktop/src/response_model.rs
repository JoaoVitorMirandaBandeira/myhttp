//! O que o painel de resposta mostra, calculado fora da thread da interface.

use std::{collections::BTreeSet, ops::Range, sync::LazyLock};

use myhttp_transport::inspect::{HexPreview, JsonLabel, hex_preview, json_tree};
use regex::Regex;
use serde_json::Value;

use crate::{
    demo::Exchange,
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
}

#[derive(Debug, Default)]
pub struct Tree {
    pub rows: Vec<TreeRow>,
    pub clipped: bool,
}

pub fn tree_rows(value: &Value, collapsed: &BTreeSet<String>) -> Tree {
    let tree = json_tree(value, collapsed, MAX_TREE_ROWS);
    Tree {
        clipped: tree.clipped,
        rows: tree
            .rows
            .into_iter()
            .map(|row| TreeRow {
                depth: row.depth,
                label: match row.label {
                    JsonLabel::Root => "raiz".to_owned(),
                    JsonLabel::Index(index) => format!("[{index}]"),
                    JsonLabel::Key(key) => match key.char_indices().nth(MAX_LABEL_CHARS) {
                        Some((end, _)) => format!("{}…", &key[..end]),
                        None => key.to_owned(),
                    },
                },
                summary: row.summary,
                child_count: row.child_count,
                pointer: row.pointer,
            })
            .collect(),
    }
}

/// Tudo o que se calcula uma vez, quando a resposta chega.
pub struct Prepared {
    pub original_rows: Vec<TextRow>,
    pub formatted_rows: Vec<TextRow>,
    /// Cores JSON de cada linha, relativas ao início dela.
    pub original_colors: Vec<Vec<(Range<usize>, u32)>>,
    pub formatted_colors: Vec<Vec<(Range<usize>, u32)>>,
    /// Só quando o corpo inteiro é um JSON que cabe na prévia.
    pub json: Option<Value>,
    pub tree: Tree,
    pub hex: HexPreview,
    pub sent: SentRequest,
    pub final_url: Option<String>,
    pub redirects: Vec<String>,
    /// Resposta de GraphQL com status 200 e `errors` na raiz: o erro está no corpo.
    pub graphql_errors: bool,
}

impl Prepared {
    /// `graphql` diz se a requisição enviada era GraphQL, e não o que a janela mostra agora.
    pub fn new(exchange: &Exchange, sent: SentRequest, redactor: &Redactor, graphql: bool) -> Self {
        let json = (exchange.is_json && !exchange.is_binary)
            .then(|| serde_json::from_str::<Value>(&exchange.original).ok())
            .flatten();
        let graphql_errors = graphql && has_graphql_errors(exchange.status, json.as_ref());
        let tree = json
            .as_ref()
            .map(|value| tree_rows(value, &BTreeSet::new()))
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
        }
    }
}

/// O GraphQL responde com HTTP 200 quando a consulta falha: o erro vem em `errors` na raiz.
fn has_graphql_errors(status: u16, json: Option<&Value>) -> bool {
    status == 200
        && json
            .and_then(|value| value.get("errors"))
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
        let with_errors = serde_json::json!({"data": null, "errors": [{"message": "x"}]});
        let empty = serde_json::json!({"data": {"a": 1}, "errors": []});
        let nested = serde_json::json!({"data": {"errors": [1]}});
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
        let tree = tree_rows(&value, &BTreeSet::new());
        assert_eq!(tree.rows.len(), 3);
        assert_eq!(tree.rows[0].label, "raiz");
        assert_eq!(tree.rows[1].label.chars().count(), MAX_LABEL_CHARS + 1);
        assert_eq!(tree.rows[2].label, "[0]");
        let collapsed = BTreeSet::from([tree.rows[1].pointer.clone()]);
        assert_eq!(tree_rows(&value, &collapsed).rows.len(), 2);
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
}
