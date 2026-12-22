use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use thiserror::Error;

pub(crate) type Row = BTreeMap<String, String>;

/// Linhas de dados de teste; cada uma vira uma iteração. Nunca fica vazio.
#[derive(Clone, PartialEq, Eq)]
pub struct DataSet {
    columns: Vec<String>,
    rows: Vec<Row>,
}

impl fmt::Debug for DataSet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Os valores podem conter credenciais.
        formatter
            .debug_struct("DataSet")
            .field("columns", &self.columns)
            .field("row_count", &self.rows.len())
            .finish_non_exhaustive()
    }
}

/// As mensagens citam a posição, nunca o conteúdo das células.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DataError {
    #[error("O arquivo de dados não está em UTF-8.")]
    Encoding,
    #[error("O arquivo de dados não tem nenhuma linha.")]
    Empty,
    #[error("Há um nome de coluna vazio, repetido ou com chaves.")]
    Column,
    #[error("Linha {line}: esperadas {expected} colunas, encontradas {found}.")]
    ColumnCount {
        line: usize,
        expected: usize,
        found: usize,
    },
    #[error("Linha {line}: aspas não foram fechadas.")]
    OpenQuote { line: usize },
    #[error("Linha {line}: há texto depois das aspas de fechamento.")]
    AfterQuote { line: usize },
    #[error("O JSON de dados deve ser uma lista de objetos.")]
    Json,
}

impl DataSet {
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    pub fn rows(&self) -> &[BTreeMap<String, String>] {
        &self.rows
    }

    /// CSV separado por vírgula, com cabeçalho na primeira linha.
    pub fn from_csv(bytes: &[u8]) -> Result<Self, DataError> {
        let mut records = parse_csv(text(bytes)?)?;
        while records.last().is_some_and(Record::is_blank) {
            records.pop();
        }
        let mut records = records.into_iter();
        let header = records.next().ok_or(DataError::Empty)?;
        let columns = column_names(header.fields.iter().map(String::as_str))?;
        let rows = records
            .map(|record| {
                if record.fields.len() != columns.len() {
                    return Err(DataError::ColumnCount {
                        line: record.line,
                        expected: columns.len(),
                        found: record.fields.len(),
                    });
                }
                Ok(columns.iter().cloned().zip(record.fields).collect())
            })
            .collect::<Result<Vec<Row>, _>>()?;
        if rows.is_empty() {
            return Err(DataError::Empty);
        }
        Ok(Self { columns, rows })
    }

    /// Lista de objetos. Textos entram sem aspas; os demais valores, como escritos no arquivo.
    pub fn from_json(bytes: &[u8]) -> Result<Self, DataError> {
        let objects: Vec<Object> =
            serde_json::from_str(text(bytes)?).map_err(|_| DataError::Json)?;
        if objects.is_empty() {
            return Err(DataError::Empty);
        }
        let mut columns = BTreeSet::new();
        let mut rows = Vec::with_capacity(objects.len());
        for Object(pairs) in objects {
            let names = column_names(pairs.iter().map(|(name, _)| name.as_str()))?;
            let mut row = Row::new();
            for (name, (_, value)) in names.into_iter().zip(pairs) {
                let raw = value.get();
                let value = if raw.starts_with('"') {
                    serde_json::from_str(raw).map_err(|_| DataError::Json)?
                } else {
                    raw.to_owned()
                };
                columns.insert(name.clone());
                row.insert(name, value);
            }
            rows.push(row);
        }
        Ok(Self {
            columns: columns.into_iter().collect(),
            rows,
        })
    }
}

/// Pares na ordem do arquivo. Um mapa descartaria chaves repetidas sem avisar.
struct Object(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Object {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Pairs;

        impl<'de> Visitor<'de> for Pairs {
            type Value = Object;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("um objeto")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Object, A::Error> {
                let mut pairs = Vec::new();
                while let Some(pair) = map.next_entry()? {
                    pairs.push(pair);
                }
                Ok(Object(pairs))
            }
        }

        deserializer.deserialize_map(Pairs)
    }
}

fn text(bytes: &[u8]) -> Result<&str, DataError> {
    let text = std::str::from_utf8(bytes).map_err(|_| DataError::Encoding)?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

/// Nomes aparados, como o núcleo faz com o conteúdo de `{{ }}`.
fn column_names<'a>(names: impl Iterator<Item = &'a str>) -> Result<Vec<String>, DataError> {
    let mut seen = BTreeSet::new();
    names
        .map(|name| {
            let name = name.trim();
            if name.is_empty() || name.contains(['{', '}']) || !seen.insert(name) {
                return Err(DataError::Column);
            }
            Ok(name.to_owned())
        })
        .collect()
}

struct Record {
    /// Linha física em que o registro começa.
    line: usize,
    fields: Vec<String>,
    quoted: bool,
}

impl Record {
    fn is_blank(&self) -> bool {
        !self.quoted && self.fields.len() == 1 && self.fields[0].is_empty()
    }
}

fn parse_csv(text: &str) -> Result<Vec<Record>, DataError> {
    let mut records = Vec::new();
    let mut fields = Vec::new();
    let mut field = String::new();
    let (mut line, mut start) = (1, 1);
    let (mut in_quotes, mut closed, mut quoted) = (false, false, false);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch != '"' {
                line += usize::from(ch == '\n');
                field.push(ch);
            } else if chars.next_if_eq(&'"').is_some() {
                field.push('"');
            } else {
                in_quotes = false;
                closed = true;
            }
            continue;
        }
        match ch {
            ',' => {
                fields.push(std::mem::take(&mut field));
                closed = false;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                fields.push(std::mem::take(&mut field));
                records.push(Record {
                    line: start,
                    fields: std::mem::take(&mut fields),
                    quoted,
                });
                line += 1;
                start = line;
                closed = false;
                quoted = false;
            }
            _ if closed => return Err(DataError::AfterQuote { line }),
            '"' if field.is_empty() => {
                in_quotes = true;
                quoted = true;
            }
            _ => field.push(ch),
        }
    }
    if in_quotes {
        return Err(DataError::OpenQuote { line: start });
    }
    if !fields.is_empty() || !field.is_empty() || quoted {
        fields.push(field);
        records.push(Record {
            line: start,
            fields,
            quoted,
        });
    }
    Ok(records)
}
