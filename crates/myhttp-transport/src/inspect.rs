//! Funções de inspeção sobre o texto de uma prévia e o corpo já recebido.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::ops::Range;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextMatches {
    pub ranges: Vec<Range<usize>>,
    pub clipped: bool,
}

/// Busca no texto decodificado, como o de [`crate::ResponsePreview::text`].
/// Compara as minúsculas Unicode de cada caractere e aceita sobreposições.
/// Retorna intervalos em bytes no texto original, sempre entre caracteres completos.
/// Uma consulta vazia retorna zero ocorrências. `clipped` indica ocorrências além do limite.
pub fn search_text(text: &str, query: &str, max_matches: usize) -> TextMatches {
    let mut result = TextMatches {
        ranges: Vec::new(),
        clipped: false,
    };
    if query.is_empty() || text.is_empty() {
        return result;
    }

    let query: String = query.chars().flat_map(char::to_lowercase).collect();
    let mut lowercase = String::with_capacity(text.len());
    lowercase.extend(text.chars().flat_map(char::to_lowercase));

    let original_offset_cursor = || {
        let mut chars = text.chars();
        let mut lower_offset = 0;
        move |offset| {
            while lower_offset < offset {
                lower_offset += chars
                    .next()?
                    .to_lowercase()
                    .map(char::len_utf8)
                    .sum::<usize>();
            }
            (lower_offset == offset).then_some(text.len() - chars.as_str().len())
        }
    };
    let mut start_offset = original_offset_cursor();
    let mut end_offset = original_offset_cursor();
    let mut offset = 0;
    while let Some(found) = lowercase[offset..].find(&query) {
        let start = offset + found;
        let end = start + query.len();
        if let (Some(start), Some(end)) = (start_offset(start), end_offset(end)) {
            if result.ranges.len() == max_matches {
                result.clipped = true;
                break;
            }
            result.ranges.push(start..end);
        }
        // Avança um caractere para permitir sobreposições e manter um limite UTF-8.
        offset = lowercase.ceil_char_boundary(start + 1);
    }
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonLabel<'a> {
    Root,
    Key(&'a str),
    Index(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonKind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonRow<'a> {
    pub depth: usize,
    pub label: JsonLabel<'a>,
    pub kind: JsonKind,
    pub summary: String,
    pub child_count: usize,
    pub pointer: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonTree<'a> {
    pub rows: Vec<JsonRow<'a>>,
    pub clipped: bool,
}

const MAX_JSON_POINTER_BYTES: usize = 16 * 1024 * 1024;

/// Percorre as linhas visíveis em pré-ordem, incluindo a raiz com ponteiro vazio.
/// Os ponteiros em `collapsed` ocultam os descendentes. Resumos de strings exibem até 80 caracteres do valor.
/// `clipped` indica linhas omitidas por `max_rows` ou pelo limite total de 16 MiB de ponteiros.
pub fn json_tree<'a>(
    value: &'a Value,
    collapsed: &BTreeSet<String>,
    max_rows: usize,
) -> JsonTree<'a> {
    type Children<'a> = Box<dyn Iterator<Item = (JsonLabel<'a>, &'a Value)> + 'a>;

    let mut rows: Vec<JsonRow<'a>> = Vec::new();
    let mut pointer_bytes_remaining = MAX_JSON_POINTER_BYTES;
    let mut stack: Vec<(Option<usize>, Children<'a>)> =
        vec![(None, Box::new(std::iter::once((JsonLabel::Root, value))))];

    while let Some((parent_row, children)) = stack.last_mut() {
        let Some((label, value)) = children.next() else {
            stack.pop();
            continue;
        };
        if rows.len() == max_rows {
            return JsonTree {
                rows,
                clipped: true,
            };
        }

        let parent = parent_row.map_or("", |index| &rows[index].pointer);
        let Some(pointer) = json_pointer(parent, label, pointer_bytes_remaining) else {
            return JsonTree {
                rows,
                clipped: true,
            };
        };
        pointer_bytes_remaining -= pointer.len();
        let (kind, summary, child_count) = json_summary(value);
        let depth = stack.len() - 1;
        let row_index = rows.len();
        let expanded = child_count > 0 && !collapsed.contains(&pointer);
        rows.push(JsonRow {
            depth,
            label,
            kind,
            summary,
            child_count,
            pointer,
        });

        if expanded {
            let children: Children<'a> = match value {
                Value::Array(items) => Box::new(
                    items
                        .iter()
                        .enumerate()
                        .map(|(index, item)| (JsonLabel::Index(index), item)),
                ),
                Value::Object(entries) => Box::new(
                    entries
                        .iter()
                        .map(|(key, item)| (JsonLabel::Key(key), item)),
                ),
                _ => continue,
            };
            stack.push((Some(row_index), children));
        }
    }

    JsonTree {
        rows,
        clipped: false,
    }
}

fn json_pointer(parent: &str, label: JsonLabel<'_>, remaining: usize) -> Option<String> {
    let index;
    let segment = match label {
        JsonLabel::Root => return Some(String::new()),
        JsonLabel::Key(key) => key,
        JsonLabel::Index(value) => {
            index = value.to_string();
            &index
        }
    };
    let base_len = parent.len() + 1 + segment.len();
    let remaining = remaining.checked_sub(base_len)?;
    let escapes = segment
        .bytes()
        .filter(|byte| matches!(byte, b'~' | b'/'))
        .count();
    if escapes > remaining {
        return None;
    }

    let mut pointer = String::with_capacity(base_len + escapes);
    pointer.push_str(parent);
    pointer.push('/');
    if escapes == 0 {
        pointer.push_str(segment);
    } else {
        for ch in segment.chars() {
            match ch {
                '~' => pointer.push_str("~0"),
                '/' => pointer.push_str("~1"),
                _ => pointer.push(ch),
            }
        }
    }
    Some(pointer)
}

fn json_summary(value: &Value) -> (JsonKind, String, usize) {
    match value {
        Value::Null => (JsonKind::Null, "null".into(), 0),
        Value::Bool(value) => (JsonKind::Bool, value.to_string(), 0),
        Value::Number(value) => (JsonKind::Number, value.to_string(), 0),
        Value::String(value) => {
            let end = value
                .char_indices()
                .nth(80)
                .map_or(value.len(), |(index, _)| index);
            let mut summary = serde_json::to_string(&value[..end]).unwrap_or_default();
            if end < value.len() {
                summary.push('…');
            }
            (JsonKind::String, summary, 0)
        }
        Value::Array(items) => (
            JsonKind::Array,
            if items.is_empty() { "[]" } else { "[…]" }.into(),
            items.len(),
        ),
        Value::Object(entries) => (
            JsonKind::Object,
            if entries.is_empty() { "{}" } else { "{…}" }.into(),
            entries.len(),
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HexRow {
    pub offset: usize,
    pub hex: String,
    pub ascii: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HexPreview {
    pub rows: Vec<HexRow>,
    pub clipped: bool,
}

/// Exibe até `max_bytes` de [`crate::HttpResponse::body`], com 16 bytes por linha.
/// Representa bytes fora do ASCII imprimível com `.`.
pub fn hex_preview(body: &[u8], max_bytes: usize) -> HexPreview {
    const ROW_BYTES: usize = 16;

    let rows = body[..body.len().min(max_bytes)]
        .chunks(ROW_BYTES)
        .enumerate()
        .map(|(index, bytes)| {
            let mut hex = String::with_capacity(bytes.len() * 3 - 1);
            for byte in bytes {
                if !hex.is_empty() {
                    hex.push(' ');
                }
                write!(hex, "{byte:02x}").expect("escrever em uma String não falha");
            }
            let ascii = bytes
                .iter()
                .map(|&byte| match byte {
                    b' '..=b'~' => char::from(byte),
                    _ => '.',
                })
                .collect();
            HexRow {
                offset: index * ROW_BYTES,
                hex,
                ascii,
            }
        })
        .collect();
    HexPreview {
        rows,
        clipped: body.len() > max_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn busca_mapeia_acentos_e_mudancas_de_tamanho_para_o_texto_original() {
        let text = "İ Café K CAFÉ i\u{307}";
        let matches = search_text(text, "cAfÉ", 2);
        assert_eq!(matches.ranges, [3..8, 13..18]);
        assert!(!matches.clipped);

        let matches = search_text(text, "I\u{307}", 2);
        assert_eq!(matches.ranges, [0..2, 19..22]);
        assert!(!matches.clipped);
        assert!(search_text("İ", "i", 1).ranges.is_empty());
        assert_eq!(
            search_text("K", "k", 1).ranges,
            std::slice::from_ref(&(0..3))
        );
    }

    #[test]
    fn busca_limita_ocorrencias_e_trata_entradas_vazias() {
        let matches = search_text("AbAbA", "aba", 1);
        assert_eq!(matches.ranges, std::slice::from_ref(&(0..3)));
        assert!(matches.clipped);
        assert_eq!(search_text("AbAbA", "aba", 2).ranges, [0..3, 2..5]);
        assert_eq!(search_text("ééé", "ÉÉ", 10).ranges, [0..4, 2..6]);
        assert!(search_text("a", "a", 0).clipped);
        for (text, query) in [("", "a"), ("a", ""), ("a", "b")] {
            let matches = search_text(text, query, 0);
            assert!(matches.ranges.is_empty());
            assert!(!matches.clipped);
        }
    }

    #[test]
    fn arvore_preserva_ordem_rotulos_e_ponteiros() {
        let value = json!({"a/~": [true, {"": null}], "z": "um\ndois"});
        let tree = json_tree(&value, &BTreeSet::new(), 6);
        assert!(!tree.clipped);
        assert_eq!(tree.rows.len(), 6);
        assert_eq!(
            tree.rows
                .iter()
                .map(|row| row.pointer.as_str())
                .collect::<Vec<_>>(),
            ["", "/a~1~0", "/a~1~0/0", "/a~1~0/1", "/a~1~0/1/", "/z"]
        );
        assert_eq!(tree.rows[0].label, JsonLabel::Root);
        assert_eq!(tree.rows[1].label, JsonLabel::Key("a/~"));
        assert_eq!(tree.rows[1].kind, JsonKind::Array);
        assert_eq!(tree.rows[1].child_count, 2);
        assert_eq!(tree.rows[2].label, JsonLabel::Index(0));
        assert_eq!(tree.rows[2].summary, "true");
        assert_eq!(tree.rows[4].depth, 3);
        assert_eq!(tree.rows[4].kind, JsonKind::Null);
        assert_eq!(tree.rows[5].summary, r#""um\ndois""#);
        for row in tree.rows {
            assert!(value.pointer(&row.pointer).is_some());
        }
    }

    #[test]
    fn arvore_limita_linhas_visiveis_e_respeita_nos_recolhidos() {
        let value = json!({"a/~": [[1], 2], "b": {}});
        let mut collapsed = BTreeSet::from(["/a~1~0".into()]);
        let tree = json_tree(&value, &collapsed, 2);
        assert!(tree.clipped);
        assert_eq!(tree.rows.len(), 2);
        assert_eq!(tree.rows[1].child_count, 2);
        let tree = json_tree(&value, &collapsed, 3);
        assert!(!tree.clipped);
        assert_eq!(tree.rows[2].pointer, "/b");
        assert_eq!(tree.rows[2].summary, "{}");

        collapsed.insert(String::new());
        let tree = json_tree(&value, &collapsed, 1);
        assert_eq!(tree.rows.len(), 1);
        assert!(!tree.clipped);
        let empty = json!([]);
        let tree = json_tree(&empty, &collapsed, 0);
        assert!(tree.rows.is_empty());
        assert!(tree.clipped);
        let tree = json_tree(&empty, &collapsed, 1);
        assert_eq!(tree.rows[0].summary, "[]");
        assert_eq!(tree.rows[0].child_count, 0);
        assert!(!tree.clipped);
    }

    #[test]
    fn arvore_limita_o_total_de_bytes_dos_ponteiros() {
        let key = "~".repeat(MAX_JSON_POINTER_BYTES / 4 - 1);
        let value = json!({(key): [0, 1]});
        let tree = json_tree(&value, &BTreeSet::new(), 4);
        assert!(tree.clipped);
        assert_eq!(tree.rows.len(), 3);
        assert_eq!(
            tree.rows.iter().map(|row| row.pointer.len()).sum::<usize>(),
            MAX_JSON_POINTER_BYTES
        );
    }

    #[test]
    fn arvore_limita_o_resumo_de_strings_sem_cortar_utf8() {
        let value = json!("á".repeat(81));
        let tree = json_tree(&value, &BTreeSet::new(), 1);
        assert_eq!(tree.rows[0].summary, format!("\"{}\"…", "á".repeat(80)));
        assert!(!tree.clipped);
    }

    #[test]
    fn previa_hexadecimal_limita_bytes_e_mostra_deslocamentos() {
        let mut body = [b'A'; 18];
        body[..3].copy_from_slice(&[b' ', 0, 0xff]);
        body[16] = b'~';
        let preview = hex_preview(&body, 17);
        assert!(preview.clipped);
        assert_eq!(preview.rows.len(), 2);
        assert_eq!(preview.rows[0].offset, 0);
        assert_eq!(preview.rows[0].hex, format!("20 00 ff{}", " 41".repeat(13)));
        assert_eq!(preview.rows[0].ascii, " ..AAAAAAAAAAAAA");
        assert_eq!(preview.rows[1].offset, 16);
        assert_eq!(preview.rows[1].hex, "7e");
        assert_eq!(preview.rows[1].ascii, "~");
        assert!(!hex_preview(&body, body.len()).clipped);
        assert!(hex_preview(&body, 0).rows.is_empty());
        assert!(hex_preview(&body, 0).clipped);
        assert!(hex_preview(&[], 0).rows.is_empty());
        assert!(!hex_preview(&[], 0).clipped);
    }
}
