//! Importação de uma linha cURL. O texto é apenas analisado: nenhum shell, processo ou
//! arquivo é usado, e os avisos e erros citam somente nomes de flags, nunca valores.

use std::{path::Path, sync::LazyLock};

use http::Method;
use regex::Regex;
use thiserror::Error;
use url::form_urlencoded;

use crate::import::FieldKind;
use crate::pairs::write_pair_line;
use crate::secret_refs::{strip_references, strip_request};
use crate::workspace::{AuthType, BodyType, Request, Upload, UploadField, new_id};

/// Mesma sintaxe de variável usada na preparação da requisição.
static VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([^{}]+?)\s*\}\}").expect("expressão de variável válida"));

/// Faixas e listas que o cURL expandiria em várias URLs sem `--globoff`.
static URL_GLOB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[(\d+-\d+|[a-zA-Z]-[a-zA-Z])(:\d+)?\]|(^|[^{])\{[^{}]*,[^{}]*\}")
        .expect("expressão de curinga válida")
});

/// Chave ou colchete escapado, que o cURL trata como literal sem `--globoff`.
static URL_ESCAPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\([\[\]{}])").expect("expressão de escape válida"));

const IMPORTED_NAME: &str = "Requisição importada";
const FORM_TYPE: &str = "application/x-www-form-urlencoded";
const JSON_TYPE: &str = "application/json";
const TEXT_TYPE: &str = "text/plain; charset=utf-8";

/// Flags longas que consomem o argumento seguinte.
const VALUE_FLAGS: &[&str] = &[
    "abstract-unix-socket",
    "alt-svc",
    "aws-sigv4",
    "cacert",
    "capath",
    "cert",
    "cert-type",
    "ciphers",
    "config",
    "connect-timeout",
    "connect-to",
    "continue-at",
    "cookie",
    "cookie-jar",
    "create-file-mode",
    "crlfile",
    "curves",
    "data",
    "data-ascii",
    "data-binary",
    "data-raw",
    "data-urlencode",
    "delegation",
    "dns-interface",
    "dns-ipv4-addr",
    "dns-ipv6-addr",
    "dns-servers",
    "doh-url",
    "dump-header",
    "egd-file",
    "engine",
    "etag-compare",
    "etag-save",
    "expect100-timeout",
    "form",
    "form-string",
    "ftp-account",
    "ftp-alternative-to-user",
    "ftp-method",
    "ftp-port",
    "happy-eyeballs-timeout-ms",
    "haproxy-clientip",
    "header",
    "hostpubmd5",
    "hostpubsha256",
    "hsts",
    "interface",
    "ip-tos",
    "ipfs-gateway",
    "json",
    "keepalive-cnt",
    "keepalive-time",
    "key",
    "key-type",
    "krb",
    "libcurl",
    "limit-rate",
    "local-port",
    "login-options",
    "mail-auth",
    "mail-from",
    "mail-rcpt",
    "max-filesize",
    "max-redirs",
    "max-time",
    "netrc-file",
    "noproxy",
    "oauth2-bearer",
    "output",
    "output-dir",
    "parallel-max",
    "pass",
    "pinnedpubkey",
    "preproxy",
    "proto",
    "proto-default",
    "proto-redir",
    "proxy",
    "proxy-cacert",
    "proxy-capath",
    "proxy-cert",
    "proxy-cert-type",
    "proxy-ciphers",
    "proxy-crlfile",
    "proxy-header",
    "proxy-key",
    "proxy-key-type",
    "proxy-pass",
    "proxy-pinnedpubkey",
    "proxy-service-name",
    "proxy-tls13-ciphers",
    "proxy-tlsauthtype",
    "proxy-tlspassword",
    "proxy-tlsuser",
    "proxy-user",
    "proxy1.0",
    "pubkey",
    "quote",
    "random-file",
    "range",
    "rate",
    "referer",
    "request",
    "request-target",
    "resolve",
    "retry",
    "retry-delay",
    "retry-max-time",
    "sasl-authzid",
    "service-name",
    "socks4",
    "socks4a",
    "socks5",
    "socks5-gssapi-service",
    "socks5-hostname",
    "speed-limit",
    "speed-time",
    "stderr",
    "telnet-option",
    "tftp-blksize",
    "time-cond",
    "tls-max",
    "tls13-ciphers",
    "tlsauthtype",
    "tlspassword",
    "tlsuser",
    "trace",
    "trace-ascii",
    "trace-config",
    "unix-socket",
    "upload-file",
    "url",
    "url-query",
    "user",
    "user-agent",
    "variable",
    "vlan-priority",
    "write-out",
];

/// Flags longas sem argumento.
const SWITCH_FLAGS: &[&str] = &[
    "anyauth",
    "append",
    "basic",
    "ca-native",
    "cert-status",
    "compressed",
    "compressed-ssh",
    "create-dirs",
    "crlf",
    "digest",
    "disable",
    "disallow-username-in-url",
    "doh-cert-status",
    "doh-insecure",
    "fail",
    "fail-early",
    "fail-with-body",
    "false-start",
    "form-escape",
    "get",
    "globoff",
    "head",
    "help",
    "http0.9",
    "http1.0",
    "http1.1",
    "http2",
    "http2-prior-knowledge",
    "http3",
    "http3-only",
    "ignore-content-length",
    "include",
    "insecure",
    "ipv4",
    "ipv6",
    "junk-session-cookies",
    "list-only",
    "location",
    "location-trusted",
    "manual",
    "negotiate",
    "netrc",
    "netrc-optional",
    "next",
    "no-alpn",
    "no-buffer",
    "no-clobber",
    "no-keepalive",
    "no-npn",
    "no-progress-meter",
    "no-sessionid",
    "ntlm",
    "ntlm-wb",
    "parallel",
    "parallel-immediate",
    "path-as-is",
    "post301",
    "post302",
    "post303",
    "progress-bar",
    "proxy-anyauth",
    "proxy-basic",
    "proxy-digest",
    "proxy-insecure",
    "proxy-negotiate",
    "proxy-ntlm",
    "proxytunnel",
    "raw",
    "remote-header-name",
    "remote-name",
    "remote-name-all",
    "remote-time",
    "remove-on-error",
    "retry-all-errors",
    "retry-connrefused",
    "sasl-ir",
    "show-error",
    "silent",
    "ssl",
    "ssl-allow-beast",
    "ssl-no-revoke",
    "ssl-reqd",
    "sslv2",
    "sslv3",
    "styled-output",
    "suppress-connect-headers",
    "tcp-fastopen",
    "tcp-nodelay",
    "tlsv1",
    "tlsv1.0",
    "tlsv1.1",
    "tlsv1.2",
    "tlsv1.3",
    "tr-encoding",
    "trace-ids",
    "trace-time",
    "use-ascii",
    "verbose",
    "version",
    "xattr",
];

fn short_flag(letter: char) -> Option<&'static str> {
    Some(match letter {
        'X' => "request",
        'H' => "header",
        'd' => "data",
        'u' => "user",
        'A' => "user-agent",
        'e' => "referer",
        'b' => "cookie",
        'G' => "get",
        'I' => "head",
        'F' => "form",
        'T' => "upload-file",
        'K' => "config",
        'k' => "insecure",
        'g' => "globoff",
        ':' => "next",
        'o' => "output",
        'w' => "write-out",
        'm' => "max-time",
        'x' => "proxy",
        'U' => "proxy-user",
        'D' => "dump-header",
        'c' => "cookie-jar",
        'E' => "cert",
        'r' => "range",
        'C' => "continue-at",
        'z' => "time-cond",
        'Y' => "speed-limit",
        'y' => "speed-time",
        't' => "telnet-option",
        'Q' => "quote",
        'P' => "ftp-port",
        's' => "silent",
        'S' => "show-error",
        'v' => "verbose",
        'i' => "include",
        'L' => "location",
        'f' => "fail",
        'O' => "remote-name",
        'J' => "remote-header-name",
        'n' => "netrc",
        'N' => "no-buffer",
        '#' => "progress-bar",
        '0' => "http1.0",
        '1' => "tlsv1",
        '2' => "sslv2",
        '3' => "sslv3",
        '4' => "ipv4",
        '6' => "ipv6",
        'j' => "junk-session-cookies",
        'l' => "list-only",
        'B' => "use-ascii",
        'M' => "manual",
        'q' => "disable",
        'R' => "remote-time",
        'V' => "version",
        'Z' => "parallel",
        'p' => "proxytunnel",
        'a' => "append",
        'h' => "help",
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurlImport {
    pub request: Request,
    pub warnings: Vec<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CurlError {
    #[error("O comando deve começar com `curl`.")]
    NotCurl,
    #[error("Há aspas ou um escape sem fechamento.")]
    Unterminated,
    #[error(
        "O comando usa {0}, que o shell interpretaria. Coloque o trecho entre aspas simples ou substitua pelo valor."
    )]
    Shell(&'static str),
    #[error("Há um escape inválido em um trecho $'...'.")]
    Escape,
    #[error("A flag {0} exige um valor.")]
    MissingValue(String),
    #[error("O comando não informa uma URL.")]
    MissingUrl,
    #[error("O comando informa mais de uma URL; importe uma requisição por vez.")]
    MultipleUrls,
    #[error("`--next` não é suportado; importe uma requisição por vez.")]
    Next,
    #[error("A URL seria lida de um arquivo (`@`), o que não é suportado.")]
    FileUrl,
    #[error("Use uma URL HTTP ou HTTPS válida.")]
    Url,
    #[error("Método HTTP inválido.")]
    Method,
    #[error("Uma requisição HEAD não pode ter corpo.")]
    HeadBody,
}

/// Retorna o texto fora das variáveis `{{nome}}`.
pub fn without_variables(text: &str) -> String {
    VARIABLE.replace_all(text, "").into_owned()
}

/// Aplica `convert` somente aos trechos fora das variáveis, que são mantidas como estão.
fn map_literals(text: &str, mut convert: impl FnMut(&str, &mut Vec<u8>)) -> Vec<u8> {
    let mut output = Vec::new();
    let mut end = 0;
    for found in VARIABLE.find_iter(text) {
        convert(&text[end..found.start()], &mut output);
        output.extend_from_slice(found.as_str().as_bytes());
        end = found.end();
    }
    convert(&text[end..], &mut output);
    output
}

/// Codificação de formulário igual à do envio, preservando `{{variaveis}}`.
pub fn encode_form_component(text: &str) -> String {
    let encoded = map_literals(text, |literal, output| {
        for part in form_urlencoded::byte_serialize(literal.as_bytes()) {
            output.extend_from_slice(part.as_bytes());
        }
    });
    String::from_utf8_lossy(&encoded).into_owned()
}

/// Inverso de [`encode_form_component`]. Retorna `None` se o resultado não for UTF-8.
pub fn decode_form_component(text: &str) -> Option<String> {
    let decoded = map_literals(text, |literal, output| {
        let bytes = literal.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            let hex = |offset: usize| {
                bytes
                    .get(index + offset)
                    .and_then(|byte| char::from(*byte).to_digit(16))
            };
            match (bytes[index], hex(1), hex(2)) {
                (b'%', Some(high), Some(low)) => {
                    output.push((high * 16 + low) as u8);
                    index += 3;
                    continue;
                }
                (b'+', ..) => output.push(b' '),
                (byte, ..) => output.push(byte),
            }
            index += 1;
        }
    });
    String::from_utf8(decoded).ok()
}

/// Codificação usada por `--data-urlencode` e `--url-query` no cURL.
fn curl_encode(text: &str) -> String {
    let encoded = map_literals(text, |literal, output| {
        for byte in literal.bytes() {
            match byte {
                b' ' => output.push(b'+'),
                byte if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) => {
                    output.push(byte);
                }
                byte => output.extend_from_slice(format!("%{byte:02X}").as_bytes()),
            }
        }
    });
    String::from_utf8_lossy(&encoded).into_owned()
}

/// Indica se o nome de cabeçalho é válido, sem considerar as variáveis que ele contenha.
pub fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && without_variables(name)
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(ch))
}

/// Linha ativa `nome=valor`, só quando ela reproduz o par sem alterações.
fn exact_line(name: &str, value: &str) -> Option<String> {
    if name.trim() != name {
        return None;
    }
    write_pair_line(name, value, '=', true).ok()
}

/// Converte o corpo em linhas `nome=valor` somente se o envio reproduzir os mesmos bytes.
fn form_lines(body: &str) -> Option<String> {
    if body.is_empty() {
        return Some(String::new());
    }
    let mut lines = Vec::new();
    for pair in body.split('&') {
        let (raw_name, raw_value) = pair.split_once('=')?;
        let name = decode_form_component(raw_name)?;
        let value = decode_form_component(raw_value)?;
        if encode_form_component(&name) != raw_name || encode_form_component(&value) != raw_value {
            return None;
        }
        lines.push(exact_line(&name, &value)?);
    }
    Some(lines.join("\n"))
}

/// Separa o texto em palavras como um shell POSIX, sem expandir nem executar nada.
/// Construções que fariam o shell agir de outra forma são recusadas.
pub fn split_curl_words(text: &str) -> Result<Vec<String>, CurlError> {
    let mut chars = text.chars().peekable();
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    // Depois de uma quebra de linha sem `\`, outra palavra seria um segundo comando.
    let mut line_ended = false;
    while let Some(ch) = chars.next() {
        match ch {
            ' ' | '\t' => words.extend(word.take()),
            '\n' => {
                words.extend(word.take());
                line_ended = !words.is_empty();
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '#' if word.is_none() => while chars.next_if(|next| *next != '\n').is_some() {},
            '\\' => match chars.next().ok_or(CurlError::Unterminated)? {
                '\n' => {}
                '\r' if chars.next_if_eq(&'\n').is_some() => {}
                escaped => push(&mut word, escaped, line_ended)?,
            },
            '\'' => {
                let target = open(&mut word, line_ended)?;
                loop {
                    match chars.next().ok_or(CurlError::Unterminated)? {
                        '\'' => break,
                        other => target.push(other),
                    }
                }
            }
            '"' => {
                let target = open(&mut word, line_ended)?;
                loop {
                    match chars.next().ok_or(CurlError::Unterminated)? {
                        '"' => break,
                        '\\' => match chars.next().ok_or(CurlError::Unterminated)? {
                            '\n' => {}
                            escaped @ ('$' | '`' | '"' | '\\') => target.push(escaped),
                            other => target.extend(['\\', other]),
                        },
                        '$' if chars.peek().copied().is_some_and(starts_expansion) => {
                            return Err(CurlError::Shell("expansão com `$`"));
                        }
                        '`' => return Err(CurlError::Shell("crases")),
                        other => target.push(other),
                    }
                }
            }
            '$' => match chars.peek().copied() {
                Some('\'') => {
                    chars.next();
                    let decoded = ansi_c(&mut chars)?;
                    open(&mut word, line_ended)?.push_str(&decoded);
                }
                Some(next) if next == '"' || starts_expansion(next) => {
                    return Err(CurlError::Shell("expansão com `$`"));
                }
                _ => push(&mut word, '$', line_ended)?,
            },
            '`' => return Err(CurlError::Shell("crases")),
            '|' => return Err(CurlError::Shell("`|`")),
            ';' => return Err(CurlError::Shell("`;`")),
            '&' => return Err(CurlError::Shell("`&`")),
            '<' | '>' => return Err(CurlError::Shell("redirecionamento com `<` ou `>`")),
            '(' | ')' => return Err(CurlError::Shell("parênteses")),
            other => push(&mut word, other, line_ended)?,
        }
    }
    words.extend(word);
    Ok(words)
}

fn open(word: &mut Option<String>, line_ended: bool) -> Result<&mut String, CurlError> {
    if line_ended {
        return Err(CurlError::Shell("uma quebra de linha sem `\\`"));
    }
    Ok(word.get_or_insert_default())
}

fn push(word: &mut Option<String>, ch: char, line_ended: bool) -> Result<(), CurlError> {
    open(word, line_ended)?.push(ch);
    Ok(())
}

fn starts_expansion(next: char) -> bool {
    next.is_ascii_alphanumeric() || "_{([*@#?$!-".contains(next)
}

/// Decodifica o conteúdo de `$'...'`, já sem a abertura.
fn ansi_c(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String, CurlError> {
    fn digits(
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
        radix: u32,
        limit: usize,
        mut value: u32,
        mut count: usize,
    ) -> Option<u32> {
        while count < limit {
            let Some(digit) = chars.peek().and_then(|ch| ch.to_digit(radix)) else {
                break;
            };
            chars.next();
            value = value * radix + digit;
            count += 1;
        }
        (count > 0).then_some(value)
    }

    let mut output = Vec::new();
    let mut buffer = [0; 4];
    // Posições em `output` dos bytes não ASCII escritos com `\xNN`.
    let mut hex_positions = Vec::new();
    loop {
        let ch = chars.next().ok_or(CurlError::Unterminated)?;
        if ch == '\'' {
            break;
        }
        if ch != '\\' {
            output.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
            continue;
        }
        let escape = chars.next().ok_or(CurlError::Unterminated)?;
        let byte = match escape {
            'a' => 7,
            'b' => 8,
            'e' | 'E' => 27,
            'f' => 12,
            'n' => b'\n',
            'r' => b'\r',
            't' => b'\t',
            'v' => 11,
            '\\' => b'\\',
            '\'' => b'\'',
            '"' => b'"',
            '?' => b'?',
            '0'..='7' => {
                let first = escape.to_digit(8).ok_or(CurlError::Escape)?;
                let value = digits(chars, 8, 3, first, 1).ok_or(CurlError::Escape)?;
                u8::try_from(value).map_err(|_| CurlError::Escape)?
            }
            'x' => digits(chars, 16, 2, 0, 0)
                .and_then(|value| u8::try_from(value).ok())
                .ok_or(CurlError::Escape)?,
            'u' | 'U' => {
                let limit = if escape == 'u' { 4 } else { 8 };
                let mut code = digits(chars, 16, limit, 0, 0).ok_or(CurlError::Escape)?;
                // Navegadores escrevem caracteres fora do plano básico como par substituto.
                if (0xd800..0xdc00).contains(&code) {
                    if chars.next() != Some('\\') || chars.next() != Some('u') {
                        return Err(CurlError::Escape);
                    }
                    let low = digits(chars, 16, 4, 0, 0)
                        .filter(|low| (0xdc00..0xe000).contains(low))
                        .ok_or(CurlError::Escape)?;
                    code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                }
                let decoded = char::from_u32(code)
                    .filter(|ch| *ch != '\0')
                    .ok_or(CurlError::Escape)?;
                output.extend_from_slice(decoded.encode_utf8(&mut buffer).as_bytes());
                continue;
            }
            other => {
                output.push(b'\\');
                output.extend_from_slice(other.encode_utf8(&mut buffer).as_bytes());
                continue;
            }
        };
        if byte == 0 {
            return Err(CurlError::Escape);
        }
        if escape == 'x' && !byte.is_ascii() {
            hex_positions.push(output.len());
        }
        output.push(byte);
    }
    String::from_utf8(output).or_else(|error| {
        // O Firefox usa em `\xNN` o código do caractere, e não um byte UTF-8.
        let mut positions = hex_positions.into_iter().peekable();
        let mut recoded = Vec::new();
        for (index, byte) in error.into_bytes().into_iter().enumerate() {
            if positions.next_if_eq(&index).is_some() {
                recoded.extend_from_slice(char::from(byte).encode_utf8(&mut buffer).as_bytes());
            } else {
                recoded.push(byte);
            }
        }
        String::from_utf8(recoded).map_err(|_| CurlError::Escape)
    })
}

/// Outros pontos e vírgulas podem fazer parte do texto ou dos parâmetros do tipo MIME.
static FORM_MODIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i);\s*(type|filename|headers|encoder)=")
        .expect("expressão de modificador multipart válida")
});

/// As aspas do próprio `-F` sobrevivem à separação das palavras do shell.
fn form_part(input: &str) -> Option<(String, &str)> {
    let input = input.trim_start();
    let Some(quoted) = input.strip_prefix('"') else {
        let end = input.find([';', ',']).unwrap_or(input.len());
        return Some((input[..end].trim_end().into(), &input[end..]));
    };
    let mut chars = quoted.chars();
    let mut part = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some((part, chars.as_str().trim_start())),
            '\\' if chars.as_str().starts_with(['"', '\\']) => part.push(chars.next()?),
            _ => part.push(ch),
        }
    }
    None
}

enum HeaderArg {
    Set(String),
    Empty,
    Remove,
}

#[derive(Default)]
struct Options {
    method: Option<String>,
    urls: Vec<String>,
    headers: Vec<(String, HeaderArg)>,
    data: Option<String>,
    multipart: Vec<UploadField>,
    /// Houve `-F`, `--form` ou `--form-string`, mesmo que nenhum campo tenha sido aceito.
    form_seen: bool,
    json: bool,
    get: bool,
    head: bool,
    user: Option<String>,
    bearer: Option<String>,
    user_agent: Option<String>,
    referer: Option<String>,
    cookies: Vec<String>,
    url_query: Vec<String>,
    other_auth: bool,
    globoff: bool,
    /// Método que o cURL usaria por causa de um conteúdo que não é importado.
    implied_method: Option<&'static str>,
    warnings: Vec<String>,
}

impl Options {
    fn warn(&mut self, warning: String) {
        if !self.warnings.contains(&warning) {
            self.warnings.push(warning);
        }
    }

    fn file_warning(&mut self, flag: &str) {
        self.warn(format!(
            "{flag}: o conteúdo viria de um arquivo, que não foi lido."
        ));
    }

    fn unknown(&mut self, flag: Option<&str>) {
        match flag {
            Some(flag) => self.warn(format!("Flag não reconhecida: {flag}.")),
            None => self.warn("Há uma flag não reconhecida.".into()),
        }
    }

    fn add_data(&mut self, piece: &str, json: bool) {
        let data = self.data.get_or_insert_default();
        if !json && !data.is_empty() {
            data.push('&');
        }
        data.push_str(piece);
    }

    fn add_form(&mut self, flag: &str, field: &str, literal: bool) {
        let Some((name, value)) = field.split_once('=').filter(|(n, _)| !n.trim().is_empty())
        else {
            return self.warn(format!(
                "{flag}: campo multipart sem nome ou sem `=` ignorado."
            ));
        };
        let name = name.to_owned();
        let (value, rest) = if literal {
            (value.to_owned(), "")
        } else if value.starts_with('<') {
            return self.file_warning(flag);
        } else if let Some(file) = value.strip_prefix('@') {
            return self.add_form_file(flag, name, file);
        } else if value.starts_with('"') {
            let Some(part) = form_part(value) else {
                return self.warn(format!(
                    "{flag}: campo de texto com aspas abertas ignorado."
                ));
            };
            part
        } else {
            let end = FORM_MODIFIER.find(value).map_or(value.len(), |m| m.start());
            (value[..end].into(), &value[end..])
        };
        if !rest.is_empty() {
            self.warn(format!(
                "{flag}: modificadores como `;type=` foram ignorados no campo de texto."
            ));
        }
        self.multipart.push(UploadField::Text { name, value });
    }

    fn add_form_file(&mut self, flag: &str, name: String, file: &str) {
        let invalid = || format!("{flag}: campo de arquivo multipart malformado ignorado.");
        let Some((path, mut rest)) = form_part(file) else {
            return self.warn(invalid());
        };
        if path.is_empty() || path == "-" {
            return self.warn(format!(
                "{flag}: campo sem caminho de arquivo ou com entrada padrão ignorado."
            ));
        }
        let mut file_name = None;
        let mut content_type = None;
        while let Some(modifier) = rest.strip_prefix(';') {
            let Some((key, value)) = modifier
                .split_once('=')
                .filter(|(k, _)| !k.contains([';', ',']))
            else {
                // Sem `=`, o modificador não muda o envio: o arquivo fica e só ele é pulado.
                let end = modifier.find([';', ',']).unwrap_or(modifier.len());
                self.warn(format!(
                    "{flag}: modificador de arquivo sem valor ignorado."
                ));
                rest = &modifier[end..];
                continue;
            };
            let key = key.trim();
            let (value, tail) = if key.eq_ignore_ascii_case("type") && !value.starts_with('"') {
                let end = FORM_MODIFIER.find(value).map_or(value.len(), |m| m.start());
                let end = value[..end].find(',').unwrap_or(end);
                (value[..end].trim().into(), &value[end..])
            } else if let Some(part) = form_part(value) {
                part
            } else {
                return self.warn(invalid());
            };
            rest = tail;
            match key.to_ascii_lowercase().as_str() {
                "filename" if !value.is_empty() => file_name = Some(value),
                "type" if !value.is_empty() => content_type = Some(value),
                _ => self.warn(format!(
                    "{flag}: modificador de arquivo vazio ou não suportado ignorado."
                )),
            }
        }
        if rest.starts_with(',') {
            return self.warn(format!(
                "{flag}: campo com vários arquivos ignorado. Use um `-F` por arquivo."
            ));
        }
        if !rest.is_empty() {
            return self.warn(invalid());
        }
        // Só uma variável no início pode tornar o caminho absoluto. Sem ela, o app lê o arquivo
        // pela própria pasta.
        if !path.starts_with("{{") && Path::new(&path).is_relative() {
            self.warn(format!(
                "{flag}: caminho relativo é resolvido pela pasta do app, não pela do terminal."
            ));
        }
        self.multipart.push(UploadField::File {
            name,
            path,
            file_name,
            content_type,
        });
    }

    fn add_header(&mut self, flag: &str, text: &str) {
        if text.starts_with('@') {
            return self.file_warning(flag);
        }
        if text.contains(['\r', '\n']) {
            return self.warn(format!("{flag}: cabeçalho com quebra de linha ignorado."));
        }
        let (name, argument) = if let Some((name, value)) = text.split_once(':') {
            let value = value.trim_start();
            let argument = if value.is_empty() {
                HeaderArg::Remove
            } else {
                HeaderArg::Set(value.into())
            };
            (name, argument)
        } else if let Some(name) = text.trim_end().strip_suffix(';') {
            (name, HeaderArg::Empty)
        } else {
            return self.warn(format!("{flag}: cabeçalho sem `:` ignorado."));
        };
        let name = name.trim();
        if !is_header_name(name) {
            return self.warn(format!("{flag}: cabeçalho com nome inválido ignorado."));
        }
        self.headers.push((name.into(), argument));
    }

    /// `name` é a flag longa equivalente e `flag` é a grafia usada no comando.
    fn apply(&mut self, name: &str, flag: &str, value: String) -> Result<(), CurlError> {
        match name {
            "request" => self.method = Some(value),
            "url" => self.urls.push(value),
            "header" => self.add_header(flag, &value),
            "data" | "data-ascii" | "data-binary" | "json" => {
                let json = name == "json";
                self.json |= json;
                if value.starts_with('@') {
                    self.file_warning(flag);
                    self.data.get_or_insert_default();
                } else {
                    self.add_data(&value, json);
                }
            }
            "data-raw" => self.add_data(&value, false),
            "data-urlencode" => match value.split_once('=') {
                Some(("", content)) => self.add_data(&curl_encode(content), false),
                Some((key, content)) => {
                    self.add_data(&format!("{key}={}", curl_encode(content)), false);
                }
                None if value.contains('@') => {
                    self.file_warning(flag);
                    self.data.get_or_insert_default();
                }
                None => self.add_data(&curl_encode(&value), false),
            },
            "url-query" => {
                if !value.starts_with('+') && !value.contains('=') && value.contains('@') {
                    self.file_warning(flag);
                } else {
                    self.url_query.push(value);
                }
            }
            "user" => self.user = Some(value),
            "oauth2-bearer" => self.bearer = Some(value),
            "user-agent" => self.user_agent = Some(value),
            "referer" => self.referer = Some(value),
            "cookie" => {
                // Sem `=`, o cURL trata o argumento como nome de arquivo.
                if value.starts_with('@') || !value.contains('=') {
                    self.file_warning(flag);
                } else if value.contains(['\r', '\n']) {
                    self.warn(format!("{flag}: cookie com quebra de linha ignorado."));
                } else {
                    self.cookies.push(value);
                }
            }
            "form" | "form-string" => {
                self.implied_method = Some("POST");
                self.form_seen = true;
                self.add_form(flag, &value, name == "form-string");
            }
            "upload-file" => {
                self.implied_method = Some("PUT");
                self.file_warning(flag);
            }
            "config" => self.file_warning(flag),
            "get" => self.get = true,
            "head" => self.head = true,
            "globoff" => self.globoff = true,
            "next" => return Err(CurlError::Next),
            "insecure" => self.warn(format!(
                "{flag} NÃO foi aplicado: a verificação do certificado TLS continua ativa."
            )),
            other => {
                self.other_auth |= matches!(
                    other,
                    "digest" | "ntlm" | "ntlm-wb" | "negotiate" | "anyauth" | "aws-sigv4"
                );
                self.warn(format!("Flag não aplicada: {flag}."));
            }
        }
        Ok(())
    }

    fn parse(words: Vec<String>) -> Result<Self, CurlError> {
        let mut words = words.into_iter();
        let program = words.next().ok_or(CurlError::NotCurl)?;
        if program != "curl" && !program.ends_with("/curl") {
            return Err(CurlError::NotCurl);
        }
        let mut options = Self::default();
        let mut only_urls = false;
        while let Some(word) = words.next() {
            if only_urls || !word.starts_with('-') || word == "-" {
                options.urls.push(word);
            } else if word == "--" {
                only_urls = true;
            } else if let Some(long) = word.strip_prefix("--") {
                let (name, inline) = match long.split_once('=') {
                    Some((name, value)) => (name, Some(value.to_owned())),
                    None => (long, None),
                };
                // Só repete nomes com aparência de flag; o resto pode ser um valor.
                let printable = name.len() <= 40
                    && name
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.');
                let flag = format!("--{name}");
                if VALUE_FLAGS.contains(&name) {
                    let value = inline
                        .or_else(|| words.next())
                        .ok_or_else(|| CurlError::MissingValue(flag.clone()))?;
                    options.apply(name, &flag, value)?;
                } else if SWITCH_FLAGS.contains(&name) {
                    options.apply(name, &flag, String::new())?;
                } else if name
                    .strip_prefix("no-")
                    .is_some_and(|base| SWITCH_FLAGS.contains(&base))
                {
                    options.warn(format!("Flag não aplicada: {flag}."));
                } else {
                    if name.starts_with("expand-") && inline.is_none() {
                        words.next();
                    }
                    options.unknown(printable.then_some(flag.as_str()));
                }
            } else {
                for (index, letter) in word.char_indices().skip(1) {
                    let flag = format!("-{letter}");
                    let Some(name) = short_flag(letter) else {
                        // O restante do grupo pode ser o valor desta flag.
                        options.unknown(letter.is_ascii_alphabetic().then_some(flag.as_str()));
                        break;
                    };
                    if VALUE_FLAGS.contains(&name) {
                        let rest = &word[index + letter.len_utf8()..];
                        let value = if rest.is_empty() {
                            words
                                .next()
                                .ok_or_else(|| CurlError::MissingValue(flag.clone()))?
                        } else {
                            rest.to_owned()
                        };
                        options.apply(name, &flag, value)?;
                        break;
                    }
                    options.apply(name, &flag, String::new())?;
                }
            }
        }
        Ok(options)
    }

    fn has_header(&self, name: &str) -> bool {
        self.headers
            .iter()
            .any(|(header, _)| header.eq_ignore_ascii_case(name))
    }

    /// Acrescenta um cabeçalho gerado por flag, que um `-H` de mesmo nome substitui.
    fn generated_header(&mut self, name: &str, flag: &str, value: String) {
        if self.has_header(name) {
            return;
        }
        if value.trim().is_empty() {
            self.warn(format!(
                "{flag}: a remoção de um cabeçalho padrão não pode ser representada."
            ));
        } else if value.contains(['\r', '\n']) {
            self.warn(format!("{flag}: valor com quebra de linha ignorado."));
        } else {
            self.headers.push((name.into(), HeaderArg::Set(value)));
        }
    }
}

/// Separa a consulta e o fragmento para acrescentar parâmetros no lugar certo.
fn append_query(url: &mut String, extra: &str) {
    if extra.is_empty() {
        return;
    }
    let end = url.find('#').unwrap_or(url.len());
    let separator = match url[..end].find('?') {
        None => "?",
        Some(_) if url[..end].ends_with(['?', '&']) => "",
        Some(_) => "&",
    };
    url.insert_str(end, &format!("{separator}{extra}"));
}

/// Completa o esquema como o cURL e retira usuário e senha da URL.
/// Sem `--globoff`, também retira o escape de chaves e colchetes.
fn normalize_url(url: &str, globoff: bool) -> Result<(String, Option<String>), CurlError> {
    let unescaped = if globoff {
        url.into()
    } else {
        URL_ESCAPE.replace_all(url, "$1")
    };
    let url: &str = &unescaped;
    if url.starts_with('@') {
        return Err(CurlError::FileUrl);
    }
    // Um `://` depois de `/`, `?` ou `#` pertence ao caminho ou à consulta.
    let explicit = url
        .split_once("://")
        .filter(|(scheme, _)| !scheme.contains(['/', '?', '#']));
    let url = match explicit {
        Some((scheme, _))
            if url.starts_with("{{")
                || scheme.eq_ignore_ascii_case("http")
                || scheme.eq_ignore_ascii_case("https") =>
        {
            url.to_owned()
        }
        Some(_) => return Err(CurlError::Url),
        None if url.starts_with("{{") => url.to_owned(),
        None if url.is_empty() => return Err(CurlError::Url),
        None => format!("http://{url}"),
    };
    let start = url
        .find("://")
        .filter(|index| !url[..*index].contains(['/', '?', '#']))
        .map_or(0, |index| index + 3);
    let end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |index| start + index);
    match url[start..end].rfind('@') {
        Some(at) => {
            let credentials = url[start..start + at].to_owned();
            let mut clean = url;
            clean.replace_range(start..=start + at, "");
            Ok((clean, Some(credentials)))
        }
        None => Ok((url, None)),
    }
}

fn percent_decode(text: &str) -> String {
    // Em usuário e senha de URL, `+` é literal.
    decode_form_component(&text.replace('+', "%2B")).unwrap_or_else(|| text.to_owned())
}

/// Converte uma linha cURL em uma requisição, sem executar nem ler nada.
pub fn import_curl(text: &str) -> Result<CurlImport, CurlError> {
    let words = split_curl_words(text)?;
    let mut options = Options::parse(words)?;
    if options.urls.len() > 1 {
        return Err(CurlError::MultipleUrls);
    }
    let address = options.urls.pop().ok_or(CurlError::MissingUrl)?;
    let (mut url, url_credentials) = normalize_url(&address, options.globoff)?;
    // O que estava escapado não é curinga.
    if !options.globoff && URL_GLOB.is_match(&URL_ESCAPE.replace_all(&address, "_")) {
        options.warn("O padrão de curinga na URL não foi expandido.".into());
    }
    // Vale mesmo sem campo aceito: o cabeçalho e o corpo do comando seguem o `-F`.
    let multipart = options.form_seen;
    if multipart && options.multipart.is_empty() {
        options
            .warn("Os campos -F foram todos ignorados; o corpo multipart ficou sem campos.".into());
    }
    let body = if options.get {
        if let Some(data) = options.data.take() {
            if multipart {
                options.warn("Com -G e multipart, os dados de -d/--data foram para a URL.".into());
            }
            append_query(&mut url, &data);
        }
        None
    } else if multipart && options.data.is_some() {
        // O corpo multipart prevalece também quando nenhum campo foi aceito.
        options.warn(
            "O corpo multipart prevalece. Os dados de -d/--data ou equivalentes foram ignorados."
                .into(),
        );
        None
    } else {
        options.data.take()
    };
    let has_body = body.is_some() || multipart;
    if options.head && has_body {
        return Err(CurlError::HeadBody);
    }

    let mut params = Vec::new();
    let query = std::mem::take(&mut options.url_query);
    let as_params: Option<Vec<_>> = query
        .iter()
        .map(|item| {
            let (name, value) = item.split_once('=').filter(|_| !item.starts_with('+'))?;
            let name = decode_form_component(name)?;
            exact_line(&name, value)
        })
        .collect();
    if let Some(lines) = as_params {
        params = lines;
    } else {
        for item in &query {
            let encoded = if let Some(raw) = item.strip_prefix('+') {
                raw.to_owned()
            } else {
                match item.split_once('=') {
                    Some(("", content)) => curl_encode(content),
                    Some((name, content)) => format!("{name}={}", curl_encode(content)),
                    None => curl_encode(item),
                }
            };
            append_query(&mut url, &encoded);
        }
    }
    if without_variables(&url)
        .chars()
        .any(|ch| ch.is_control() || ch == ' ')
    {
        return Err(CurlError::Url);
    }

    let method = match options.method.take() {
        Some(method) => Method::from_bytes(method.trim().to_ascii_uppercase().as_bytes())
            .map_err(|_| CurlError::Method)?
            .to_string(),
        None if options.head => "HEAD".into(),
        None if has_body => "POST".into(),
        None => options.implied_method.unwrap_or("GET").into(),
    };
    if method == "HEAD" && has_body {
        return Err(CurlError::HeadBody);
    }

    for (name, argument) in &options.headers {
        let generated = ["accept", "host", "user-agent"]
            .iter()
            .any(|default| name.eq_ignore_ascii_case(default))
            || (has_body && name.eq_ignore_ascii_case("content-type"));
        let replaced = options.headers.iter().any(|(other, argument)| {
            other.eq_ignore_ascii_case(name) && !matches!(argument, HeaderArg::Remove)
        });
        if matches!(argument, HeaderArg::Remove) && generated && !replaced {
            let warning = "-H: a remoção de um cabeçalho padrão não pode ser representada; o app pode enviá-lo.";
            if !options.warnings.iter().any(|item| item == warning) {
                options.warnings.push(warning.into());
            }
        }
    }

    let explicit_auth = options.has_header("authorization");
    if options.json && !multipart {
        if !options.has_header("content-type") {
            options
                .headers
                .push(("Content-Type".into(), HeaderArg::Set(JSON_TYPE.into())));
        }
        if !options.has_header("accept") {
            options
                .headers
                .push(("Accept".into(), HeaderArg::Set(JSON_TYPE.into())));
        }
    }
    if let Some(agent) = options.user_agent.take() {
        options.generated_header("User-Agent", "-A/--user-agent", agent);
    }
    if let Some(referer) = options.referer.take() {
        match referer.strip_suffix(";auto") {
            Some(base) => {
                options.warn("-e/--referer: a opção `;auto` não foi aplicada.".into());
                if !base.is_empty() {
                    options.generated_header("Referer", "-e/--referer", base.into());
                }
            }
            None => options.generated_header("Referer", "-e/--referer", referer),
        }
    }
    if !options.cookies.is_empty() {
        let cookies = std::mem::take(&mut options.cookies).join("; ");
        options.generated_header("Cookie", "-b/--cookie", cookies);
    }

    let mut headers: Vec<(String, String)> = std::mem::take(&mut options.headers)
        .into_iter()
        .filter_map(|(name, argument)| match argument {
            HeaderArg::Set(value) => Some((name, value)),
            HeaderArg::Empty => Some((name, String::new())),
            HeaderArg::Remove => None,
        })
        .collect();

    let mut auth_type = AuthType::None;
    let mut auth_name = String::new();
    let mut auth_value = String::new();
    let mut user = options.user.take();
    // Antes de separar usuário e senha: o `:` partiria a referência, que passaria sem aviso.
    let user_reference = user.as_mut().is_some_and(|user| strip_references(user) > 0);
    let bearer = options.bearer.take();
    if explicit_auth {
        if user.is_some() || bearer.is_some() || url_credentials.is_some() {
            options.warn(
                "O cabeçalho Authorization prevalece; as demais credenciais foram ignoradas."
                    .into(),
            );
        }
        let mut found = headers
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| name.eq_ignore_ascii_case("authorization"));
        if let (Some((index, (_, value))), None) = (found.next(), found.next())
            && let Some(token) = value.strip_prefix("Bearer ")
            && !token.is_empty()
            && token.trim() == token
        {
            auth_type = AuthType::Bearer;
            auth_value = token.into();
            headers.remove(index);
        }
    } else if let Some(token) = bearer {
        if user.is_some() {
            options.warn("-u/--user foi ignorado em favor de --oauth2-bearer.".into());
        }
        auth_type = AuthType::Bearer;
        auth_value = token;
    } else if let Some(user) = user {
        if options.other_auth {
            options.warn(
                "-u/--user não foi aplicado: o esquema de autenticação não é suportado.".into(),
            );
        } else {
            let (name, password) = user.split_once(':').unwrap_or_else(|| {
                options.warn("-u/--user sem senha: o cURL a pediria; preencha no app.".into());
                (&user, "")
            });
            auth_type = AuthType::Basic;
            auth_name = name.into();
            auth_value = password.into();
        }
    } else if let Some(credentials) = url_credentials {
        let (name, password) = credentials.split_once(':').unwrap_or((&credentials, ""));
        auth_type = AuthType::Basic;
        auth_name = percent_decode(name);
        auth_value = percent_decode(password);
    }

    let mut body_type = BodyType::None;
    let mut content = String::new();
    if multipart {
        headers.retain(|(name, value)| {
            if !name.eq_ignore_ascii_case("content-type") {
                return true;
            }
            let media = value.split(';').next().unwrap_or_default().trim();
            if !media.eq_ignore_ascii_case("multipart/form-data") {
                options.warn(
                    "Content-Type ignorado. O envio multipart gera o próprio cabeçalho.".into(),
                );
            }
            false
        });
    } else if let Some(data) = body {
        let types: Vec<usize> = headers
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| name.eq_ignore_ascii_case("content-type"))
            .map(|(index, _)| index)
            .collect();
        let declared = match types.as_slice() {
            [] => FORM_TYPE.to_owned(),
            [index] => headers[*index].1.clone(),
            _ => String::new(),
        };
        let media = declared
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let form = (declared == FORM_TYPE).then(|| form_lines(&data)).flatten();
        let is_default;
        (body_type, content, is_default) = if let Some(lines) = form {
            (BodyType::Form, lines, true)
        } else if media == JSON_TYPE || media.ends_with("+json") {
            (BodyType::Json, data, declared == JSON_TYPE)
        } else {
            (BodyType::Text, data, declared == TEXT_TYPE)
        };
        match types.as_slice() {
            [index] if is_default => {
                headers.remove(*index);
            }
            [] if !is_default => headers.push(("Content-Type".into(), FORM_TYPE.into())),
            _ => {}
        }
    }

    let headers = headers
        .iter()
        .map(|(name, value)| {
            if value.is_empty() {
                format!("{name}:")
            } else {
                format!("{name}: {value}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut request = Request {
        disabled_inherited_headers: Vec::new(),
        id: new_id(),
        name: IMPORTED_NAME.into(),
        method,
        url,
        headers,
        params: params.join("\n"),
        body_type,
        body: content,
        upload: multipart.then_some(Upload::Multipart {
            fields: std::mem::take(&mut options.multipart),
        }),
        graphql: None,
        auth_type,
        auth_name,
        auth_value,
        folder: String::new(),
        variables: Default::default(),
        script_before: String::new(),
        script_after: String::new(),
        extra: Default::default(),
    };
    let mut fields: Vec<_> = strip_request(&mut request).fields().collect();
    // Um `-F` sem campo continua multipart. Campos tirados por referência de segredo somem
    // por inteiro, como antes, e não contam aqui.
    if multipart && request.upload.is_none() && !fields.contains(&FieldKind::FormFields) {
        request.upload = Some(Upload::Multipart { fields: Vec::new() });
    }
    if user_reference && !fields.contains(&FieldKind::Auth) {
        fields.insert(0, FieldKind::Auth);
    }
    if !fields.is_empty() {
        let fields: Vec<_> = fields.iter().map(ToString::to_string).collect();
        options.warn(format!(
            "O comando citava referências de segredos, removidas de: {}.",
            fields.join(", ")
        ));
    }

    Ok(CurlImport {
        request,
        warnings: options.warnings,
    })
}
