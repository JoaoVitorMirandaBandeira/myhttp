//! O que o painel de resposta mostra, calculado fora da thread da interface.

use std::{collections::BTreeSet, ops::Range};

use myhttp_transport::inspect::{HexPreview, JsonLabel, hex_preview, json_tree};
use serde_json::Value;

use crate::{
    demo::Exchange,
    redaction::{Redactor, SentRequest},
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
    /// Só quando o corpo inteiro é um JSON que cabe na prévia.
    pub json: Option<Value>,
    pub tree: Tree,
    pub hex: HexPreview,
    pub sent: SentRequest,
    pub final_url: Option<String>,
    pub redirects: Vec<String>,
}

impl Prepared {
    pub fn new(exchange: &Exchange, sent: SentRequest, redactor: &Redactor) -> Self {
        let json = (exchange.is_json && !exchange.is_binary)
            .then(|| serde_json::from_str::<Value>(&exchange.original).ok())
            .flatten();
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
        let transport = exchange.transport.as_ref();
        Self {
            original_rows: text_rows(&exchange.original),
            formatted_rows: text_rows(&exchange.formatted),
            json,
            tree,
            hex,
            sent,
            final_url: transport.map(|transport| redactor.url(&transport.final_url)),
            redirects: transport
                .into_iter()
                .flat_map(|transport| &transport.redirects)
                .map(|hop| {
                    let target = url::Url::parse(&hop.target_url)
                        .map_or_else(|_| "destino ilegível".to_owned(), |url| redactor.url(&url));
                    format!("{} → {target}", hop.status)
                })
                .collect(),
        }
    }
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
