//! Comparação de duas respostas guardadas: status, cabeçalhos e corpo. Função pura, sem a janela
//! nem arquivo. Quem chama diz qual resposta é a mais antiga.

use crate::json_format::format_json;

/// Células da tabela de LCS (`linhas de A × linhas de B`). Acima disso, os corpos não são
/// comparados linha a linha.
pub const MAX_DIFF_CELLS: usize = 4_000_000;
/// Linhas que mudam, mostradas no comparativo. O resto fica de fora, com aviso.
pub const MAX_REPORT_LINES: usize = 2_000;
/// Mesma máscara do histórico para cabeçalhos sensíveis. É o que chega do arquivo.
const MASK: &str = "[REDACTED]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Same,
    /// Só na resposta mais antiga: `−` na tela.
    Removed,
    /// Só na resposta mais nova: `+` na tela.
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub mark: Mark,
    pub text: String,
}

/// Uma das respostas do par, com o que a comparação usa.
#[derive(Clone, Copy)]
pub struct Side<'a> {
    pub status: u16,
    pub headers: &'a [(String, String)],
    pub body: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Body {
    Equal,
    Changed {
        /// Só as linhas que mudam, até `MAX_REPORT_LINES`. As iguais já saíram.
        lines: Vec<Line>,
        /// Todas as linhas que mudam, cortadas ou não.
        total: usize,
        /// Mais linhas que `MAX_REPORT_LINES` mudaram: o final ficou de fora.
        clipped: bool,
    },
    /// Grande demais para comparar linha a linha.
    TooLarge,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Comparison {
    /// Só quando os status são diferentes: (mais antigo, mais novo).
    pub status: Option<(u16, u16)>,
    /// Só as linhas que mudam: `−` para o mais antigo e `+` para o mais novo.
    pub headers: Vec<Line>,
    /// Cabeçalhos que vieram mascarados nos dois lados, e por isso não foram comparados.
    pub masked_headers: usize,
    pub body: Body,
    /// Como o corpo foi comparado, para o relatório dizer.
    pub notes: Vec<String>,
}

/// Compara `older` com `newer`. Em JSON dos dois lados, compara o texto formatado com
/// `format_json`: espaços e quebras não contam, a ordem das chaves conta, e números ficam como vieram.
pub fn compare(older: Side<'_>, newer: Side<'_>) -> Comparison {
    let mut notes = Vec::new();
    let (old_text, new_text) = match (json_text(older.body), json_text(newer.body)) {
        (Some(old), Some(new)) => {
            notes.push(
                "Os dois corpos são JSON: comparados formatados. Espaços e quebras não contam; a ordem das chaves conta, e os números são comparados como escritos."
                    .to_owned(),
            );
            (old, new)
        }
        _ => (older.body.to_owned(), newer.body.to_owned()),
    };
    let (headers, masked_headers) = header_lines(older.headers, newer.headers);
    let body = match lines_diff(&old_text, &new_text) {
        None => Body::TooLarge,
        Some(lines) => {
            // Tira as iguais antes de cortar: o limite vale para diferenças, não para linhas de contexto.
            let mut changes: Vec<Line> = lines
                .into_iter()
                .filter(|line| line.mark != Mark::Same)
                .collect();
            if changes.is_empty() {
                Body::Equal
            } else {
                let total = changes.len();
                changes.truncate(MAX_REPORT_LINES);
                Body::Changed {
                    lines: changes,
                    total,
                    clipped: total > MAX_REPORT_LINES,
                }
            }
        }
    };
    Comparison {
        status: (older.status != newer.status).then_some((older.status, newer.status)),
        headers,
        masked_headers,
        body,
        notes,
    }
}

/// O corpo formatado, se ele é um JSON válido. Vazio ou texto comum fica de fora.
fn json_text(body: &str) -> Option<String> {
    if body.trim().is_empty() {
        return None;
    }
    format_json(body).ok()
}

/// Diferenças de cabeçalhos por nome, sem diferenciar maiúsculas. Um nome repetido conta todos os
/// valores, na ordem. Devolve as linhas e quantos nomes vieram mascarados nos dois lados.
fn header_lines(older: &[(String, String)], newer: &[(String, String)]) -> (Vec<Line>, usize) {
    let older = group(older);
    let newer = group(newer);
    let mut names: Vec<&str> = older.iter().map(|(name, _)| name.as_str()).collect();
    for (name, _) in &newer {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    let values = |groups: &[(String, Vec<String>)], name: &str| -> Vec<String> {
        groups
            .iter()
            .find(|(other, _)| other == name)
            .map(|(_, values)| values.clone())
            .unwrap_or_default()
    };
    let mut lines = Vec::new();
    let mut masked = 0;
    for name in names {
        let (old, new) = (values(&older, name), values(&newer, name));
        let hidden = |values: &[String]| values.iter().any(|value| value.contains(MASK));
        // Mascarado dos dois lados não é igual nem diferente: o valor não está lá para dizer.
        if hidden(&old) && hidden(&new) {
            masked += 1;
            continue;
        }
        if old == new {
            continue;
        }
        for value in old {
            lines.push(Line {
                mark: Mark::Removed,
                text: format!("{name}: {value}"),
            });
        }
        for value in new {
            lines.push(Line {
                mark: Mark::Added,
                text: format!("{name}: {value}"),
            });
        }
    }
    (lines, masked)
}

/// Agrupa valores pelo nome em minúsculas, na ordem em que cada nome aparece.
fn group(headers: &[(String, String)]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        match groups.iter_mut().find(|(other, _)| *other == name) {
            Some((_, values)) => values.push(value.clone()),
            None => groups.push((name, vec![value.clone()])),
        }
    }
    groups
}

/// Diff de linhas por LCS, depois de cortar o prefixo e o sufixo iguais. `None` se a tabela
/// passaria de `MAX_DIFF_CELLS`. Cada texto se divide em `\n`, e juntar as linhas de um lado
/// (sem `Added`) devolve o texto original, com ou sem quebra final.
pub fn lines_diff(old: &str, new: &str) -> Option<Vec<Line>> {
    let a: Vec<&str> = old.split('\n').collect();
    let b: Vec<&str> = new.split('\n').collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let middle_a = &a[prefix..a.len() - suffix];
    let middle_b = &b[prefix..b.len() - suffix];
    let (n, m) = (middle_a.len(), middle_b.len());
    if n.saturating_mul(m) > MAX_DIFF_CELLS {
        return None;
    }

    // `table[i][j]` é o LCS dos sufixos `middle_a[i..]` e `middle_b[j..]`, em uma tabela só.
    let width = m + 1;
    let mut table = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[i * width + j] = if middle_a[i] == middle_b[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }

    let line = |mark, text: &str| Line {
        mark,
        text: text.to_owned(),
    };
    let mut lines: Vec<Line> = a[..prefix]
        .iter()
        .map(|text| line(Mark::Same, text))
        .collect();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if middle_a[i] == middle_b[j] {
            lines.push(line(Mark::Same, middle_a[i]));
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            lines.push(line(Mark::Removed, middle_a[i]));
            i += 1;
        } else {
            lines.push(line(Mark::Added, middle_b[j]));
            j += 1;
        }
    }
    lines.extend(middle_a[i..].iter().map(|text| line(Mark::Removed, text)));
    lines.extend(middle_b[j..].iter().map(|text| line(Mark::Added, text)));
    lines.extend(
        a[a.len() - suffix..]
            .iter()
            .map(|text| line(Mark::Same, text)),
    );
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side<'a>(status: u16, headers: &'a [(String, String)], body: &'a str) -> Side<'a> {
        Side {
            status,
            headers,
            body,
        }
    }

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    /// Lado antigo e lado novo, reconstruídos a partir das linhas.
    fn rebuild(lines: &[Line]) -> (String, String) {
        let side = |keep: fn(Mark) -> bool| {
            lines
                .iter()
                .filter(|line| keep(line.mark))
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        (
            side(|mark| mark != Mark::Added),
            side(|mark| mark != Mark::Removed),
        )
    }

    #[test]
    fn o_diff_reconstroi_os_dois_lados_inclusive_com_quebras_no_fim() {
        let samples = [
            ("", ""),
            ("", "a"),
            ("a", ""),
            ("a\n", "a"),
            ("a\nb\nc", "a\nx\nc\nd"),
            ("1\n2\n3\n4\n5", "5\n4\n3\n2\n1"),
            ("x\n\ny\n", "\n\nx\ny\n\n"),
        ];
        for (old, new) in samples {
            let lines = lines_diff(old, new).unwrap();
            assert_eq!(
                rebuild(&lines),
                (old.to_owned(), new.to_owned()),
                "{old:?} → {new:?}"
            );
        }
    }

    #[test]
    fn textos_iguais_nao_tem_marca() {
        let lines = lines_diff("a\nb", "a\nb").unwrap();
        assert!(lines.iter().all(|line| line.mark == Mark::Same));
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn o_diff_marca_so_o_que_muda() {
        let lines = lines_diff("a\nb\nc", "a\nx\nc").unwrap();
        let marks: Vec<(Mark, &str)> = lines
            .iter()
            .map(|line| (line.mark, line.text.as_str()))
            .collect();
        assert_eq!(
            marks,
            [
                (Mark::Same, "a"),
                (Mark::Removed, "b"),
                (Mark::Added, "x"),
                (Mark::Same, "c"),
            ]
        );
    }

    #[test]
    fn corpo_grande_demais_nao_e_comparado_linha_a_linha() {
        let old: String = (0..2_100).map(|i| format!("velho {i}\n")).collect();
        let new: String = (0..2_100).map(|i| format!("novo {i}\n")).collect();
        assert!(lines_diff(&old, &new).is_none());
        assert_eq!(
            compare(side(200, &[], &old), side(200, &[], &new)).body,
            Body::TooLarge
        );
    }

    #[test]
    fn comparativo_longo_e_cortado_com_aviso() {
        let old = "";
        let new: String = (0..MAX_REPORT_LINES + 10)
            .map(|i| format!("{i}\n"))
            .collect();
        match compare(side(200, &[], old), side(200, &[], &new)).body {
            Body::Changed {
                lines,
                total,
                clipped,
            } => {
                assert!(clipped);
                assert_eq!(lines.len(), MAX_REPORT_LINES);
                assert!(total > MAX_REPORT_LINES);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn diferenca_depois_de_muitas_linhas_iguais_nao_some() {
        // Mais linhas iguais que o limite antes da única mudança: ela tem de aparecer e ser contada.
        let old: String = (0..MAX_REPORT_LINES + 500)
            .map(|i| format!("linha {i}\n"))
            .collect();
        let new = old.replacen(
            &format!("linha {}\n", MAX_REPORT_LINES + 200),
            "trocada\n",
            1,
        );
        match compare(side(200, &[], &old), side(200, &[], &new)).body {
            Body::Changed {
                lines,
                total,
                clipped,
            } => {
                assert_eq!(total, 2);
                assert!(!clipped);
                assert!(
                    lines
                        .iter()
                        .any(|line| line.text == "trocada" && line.mark == Mark::Added)
                );
                assert!(lines.iter().all(|line| line.mark != Mark::Same));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn status_diferente_e_reportado_so_quando_muda() {
        let same = compare(side(200, &[], "x"), side(200, &[], "x"));
        assert_eq!(same.status, None);
        assert_eq!(same.body, Body::Equal);
        let changed = compare(side(200, &[], "x"), side(404, &[], "x"));
        assert_eq!(changed.status, Some((200, 404)));
    }

    #[test]
    fn json_compara_sem_formatacao_mas_com_a_ordem_das_chaves() {
        let compact = r#"{"a":1,"b":[1,2]}"#;
        let spaced = "{\n  \"a\": 1,\n  \"b\": [ 1, 2 ]\n}";
        let result = compare(side(200, &[], compact), side(200, &[], spaced));
        assert_eq!(result.body, Body::Equal);
        assert_eq!(result.notes.len(), 1);

        let reordered = compare(
            side(200, &[], r#"{"a":1,"b":2}"#),
            side(200, &[], r#"{"b":2,"a":1}"#),
        );
        assert!(matches!(reordered.body, Body::Changed { .. }));
    }

    #[test]
    fn json_nao_troca_numeros_por_outra_escrita() {
        let result = compare(
            side(200, &[], r#"{"valor":1.0}"#),
            side(200, &[], r#"{"valor":1}"#),
        );
        assert!(matches!(result.body, Body::Changed { .. }));
        let big = compare(
            side(200, &[], r#"{"id":9007199254740993}"#),
            side(200, &[], r#"{"id":9007199254740992}"#),
        );
        assert!(matches!(big.body, Body::Changed { .. }));
    }

    #[test]
    fn texto_comum_compara_como_texto() {
        let result = compare(side(200, &[], "texto um"), side(200, &[], "texto  um"));
        assert!(result.notes.is_empty());
        assert!(matches!(result.body, Body::Changed { .. }));
        // JSON de um lado só também fica como texto, sem nota.
        let mixed = compare(
            side(200, &[], "{\"a\":1}"),
            side(200, &[], "{ \"a\":1 } fim"),
        );
        assert!(mixed.notes.is_empty());
        assert!(matches!(mixed.body, Body::Changed { .. }));
    }

    #[test]
    fn cabecalhos_comparam_pelo_nome_sem_maiusculas_e_com_repetidos() {
        let old = headers(&[
            ("Content-Type", "text/plain"),
            ("Set-Cookie", "a=1"),
            ("Set-Cookie", "b=2"),
        ]);
        let new = headers(&[
            ("content-type", "text/plain"),
            ("set-cookie", "a=1"),
            ("X-Novo", "1"),
        ]);
        let result = compare(side(200, &old, ""), side(200, &new, ""));
        let texts: Vec<(Mark, &str)> = result
            .headers
            .iter()
            .map(|line| (line.mark, line.text.as_str()))
            .collect();
        assert_eq!(
            texts,
            [
                (Mark::Removed, "set-cookie: a=1"),
                (Mark::Removed, "set-cookie: b=2"),
                (Mark::Added, "set-cookie: a=1"),
                (Mark::Added, "x-novo: 1"),
            ]
        );
    }

    #[test]
    fn cabecalho_mascarado_dos_dois_lados_nao_vira_igual_nem_diferente() {
        let old = headers(&[
            ("Set-Cookie", "[REDACTED]"),
            ("Authorization", "Bearer [REDACTED]"),
        ]);
        let new = headers(&[
            ("set-cookie", "[REDACTED]"),
            ("Authorization", "Bearer [REDACTED]"),
        ]);
        let result = compare(side(200, &old, ""), side(200, &new, ""));
        assert!(result.headers.is_empty());
        assert_eq!(result.masked_headers, 2);

        // Mascarado de um lado só: é diferença, porque o outro lado tem o valor.
        let masked = headers(&[("Set-Cookie", "[REDACTED]")]);
        let real = headers(&[("Set-Cookie", "c=3")]);
        let result = compare(side(200, &masked, ""), side(200, &real, ""));
        assert_eq!(result.masked_headers, 0);
        assert_eq!(result.headers.len(), 2);

        // Valor real igual dos dois lados continua igual.
        let same = headers(&[("X-Id", "7")]);
        let result = compare(side(200, &same, ""), side(200, &same, ""));
        assert!(result.headers.is_empty());
        assert_eq!(result.masked_headers, 0);
    }
}
