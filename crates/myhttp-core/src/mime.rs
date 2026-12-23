/// Tipo enviado para arquivos multipart sem tipo informado.
pub const DEFAULT_MIME: &str = "application/octet-stream";

/// `tipo/subtipo` com parâmetros opcionais `nome=valor` ou `nome="valor"` (RFC 9110).
pub fn is_valid_mime(value: &str) -> bool {
    fn is_token(text: &str) -> bool {
        !text.is_empty()
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
    }
    /// Devolve o que sobra depois da aspa que fecha a string.
    fn after_quoted(text: &str) -> Option<&str> {
        let mut escaped = false;
        for (index, byte) in text.bytes().enumerate() {
            match byte {
                b'\t' | b' '..=b'~' if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => return Some(&text[index + 1..]),
                b'\t' | b' '..=b'~' => {}
                _ => return None,
            }
        }
        None
    }
    const SPACE: [char; 2] = [' ', '\t'];

    let end = value.find(';').unwrap_or(value.len());
    let (essence, mut rest) = value.split_at(end);
    let Some((kind, subtype)) = essence.trim_end_matches(SPACE).split_once('/') else {
        return false;
    };
    if !is_token(kind) || !is_token(subtype) {
        return false;
    }
    while let Some(parameter) = rest.strip_prefix(';') {
        let Some((name, value)) = parameter.trim_start_matches(SPACE).split_once('=') else {
            return false;
        };
        if !is_token(name) {
            return false;
        }
        rest = match value.strip_prefix('"') {
            Some(quoted) => match after_quoted(quoted) {
                Some(rest) => rest.trim_start_matches(SPACE),
                None => return false,
            },
            None => {
                let end = value.find(';').unwrap_or(value.len());
                let (token, rest) = value.split_at(end);
                if !is_token(token.trim_end_matches(SPACE)) {
                    return false;
                }
                rest
            }
        };
    }
    rest.is_empty()
}
