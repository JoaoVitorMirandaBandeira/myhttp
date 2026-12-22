//! PEM para DER, que é o que o transporte recebe. Um arquivo sem `-----BEGIN` já é DER.

/// Todos os certificados do arquivo: um pacote de CAs ou a cadeia do cliente.
pub fn certificates(bytes: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
    if !is_pem(bytes) {
        return Ok(vec![bytes.to_vec()]);
    }
    let certificates = blocks(&String::from_utf8_lossy(bytes))?
        .into_iter()
        .filter(|block| matches!(block.label.as_str(), "CERTIFICATE" | "X509 CERTIFICATE"))
        .map(|block| decode(&block.body))
        .collect::<Result<Vec<_>, _>>()?;
    if certificates.is_empty() {
        return Err("nenhum certificado no arquivo PEM");
    }
    Ok(certificates)
}

/// A primeira chave privada do arquivo, sem senha.
pub fn private_key(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    if !is_pem(bytes) {
        return Ok(bytes.to_vec());
    }
    let block = blocks(&String::from_utf8_lossy(bytes))?
        .into_iter()
        .find(|block| block.label.ends_with("PRIVATE KEY"))
        .ok_or("nenhuma chave privada no arquivo PEM")?;
    if block.encrypted || block.label == "ENCRYPTED PRIVATE KEY" {
        return Err("chaves protegidas por senha não são suportadas");
    }
    if !matches!(
        block.label.as_str(),
        "PRIVATE KEY" | "RSA PRIVATE KEY" | "EC PRIVATE KEY"
    ) {
        return Err("formato de chave privada não suportado");
    }
    decode(&block.body)
}

struct Block {
    label: String,
    body: String,
    /// Cabeçalho `Proc-Type` do OpenSSL antigo.
    encrypted: bool,
}

fn is_pem(bytes: &[u8]) -> bool {
    bytes.windows(10).any(|window| window == b"-----BEGIN")
}

fn blocks(text: &str) -> Result<Vec<Block>, &'static str> {
    let mut blocks = Vec::new();
    let mut open: Option<Block> = None;
    for line in text.lines().map(str::trim) {
        let marker = |kind: &str| {
            line.strip_prefix(kind)
                .and_then(|rest| rest.strip_suffix("-----"))
        };
        if let Some(label) = marker("-----BEGIN ") {
            if open.is_some() {
                return Err("PEM inválido: bloco sem END");
            }
            open = Some(Block {
                label: label.to_owned(),
                body: String::new(),
                encrypted: false,
            });
        } else if let Some(label) = marker("-----END ") {
            let block = open.take().filter(|block| block.label == label);
            blocks.push(block.ok_or("PEM inválido: END sem BEGIN correspondente")?);
        } else if let Some(block) = &mut open {
            match line.split_once(':') {
                Some((name, value)) => {
                    block.encrypted |= name == "Proc-Type" && value.contains("ENCRYPTED");
                }
                None => block.body.push_str(line),
            }
        }
    }
    if open.is_some() {
        return Err("PEM inválido: bloco sem END");
    }
    Ok(blocks)
}

fn decode(text: &str) -> Result<Vec<u8>, &'static str> {
    const INVALID: &str = "PEM inválido: base64 incorreto";
    let data = text.trim_end_matches('=');
    if data.is_empty() || !text.len().is_multiple_of(4) || text.len() - data.len() > 2 {
        return Err(INVALID);
    }
    let mut bytes = Vec::with_capacity(data.len() / 4 * 3 + 2);
    let (mut buffer, mut bits) = (0_u32, 0);
    for byte in data.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(INVALID),
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Ok(bytes)
}
