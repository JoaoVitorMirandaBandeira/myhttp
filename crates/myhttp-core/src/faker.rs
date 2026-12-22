//! Dados falsos de `{{faker.<chave>}}`: uma tabela só, lida pelo núcleo e pela janela.
//!
//! Cada ocorrência no envio gera um valor novo. O exemplo de cada chave é fixo, para a lista
//! de sugestões não mudar a cada tecla. Datas e horas saem em UTC.

use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use fake::faker::address::raw::{BuildingNumber, StreetName};
use fake::faker::internet::raw::UserAgent;
use fake::faker::name::raw::{FirstName, LastName, Name};
use fake::faker::phone_number::raw::{CellNumber, PhoneNumber};
use fake::locales::{EN, PT_BR};
use fake::{Fake, Faker};

/// Prefixo das referências, depois dele vem a chave.
pub const FAKE_PREFIX: &str = "faker.";

/// Como o valor sai dentro de um corpo JSON, fora de aspas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FakeKind {
    /// Texto: vira string JSON, com aspas e escape.
    Text,
    /// Número: sai cru, sem aspas.
    Number,
    /// Booleano: sai cru, sem aspas.
    Boolean,
}

/// Uma chave de dados falsos.
#[derive(Debug)]
pub struct FakeKey {
    /// Nome depois de `faker.`, em minúsculas e sem acento, com `_`.
    pub name: &'static str,
    pub kind: FakeKind,
    /// Valor fixo mostrado na lista de sugestões. O envio gera outro.
    pub example: &'static str,
    generate: fn() -> String,
}

impl FakeKey {
    /// Gera um valor novo. Não guarda nada entre chamadas.
    pub fn generate(&self) -> String {
        (self.generate)()
    }
}

/// Chave de uma referência como `faker.nome`, ou `None` se não for uma chave conhecida.
pub fn fake_key(reference: &str) -> Option<&'static FakeKey> {
    let name = reference.strip_prefix(FAKE_PREFIX)?;
    FAKE_KEYS.iter().find(|key| key.name == name)
}

/// Todas as chaves, na ordem em que a janela as sugere.
pub const FAKE_KEYS: &[FakeKey] = &[
    FakeKey {
        name: "nome",
        kind: FakeKind::Text,
        example: "Maria Silva",
        generate: nome,
    },
    FakeKey {
        name: "primeiro_nome",
        kind: FakeKind::Text,
        example: "Maria",
        generate: primeiro_nome,
    },
    FakeKey {
        name: "sobrenome",
        kind: FakeKind::Text,
        example: "Silva",
        generate: sobrenome,
    },
    FakeKey {
        name: "email",
        kind: FakeKind::Text,
        example: "maria.silva@example.com",
        generate: email,
    },
    FakeKey {
        name: "usuario",
        kind: FakeKind::Text,
        example: "maria482",
        generate: usuario,
    },
    FakeKey {
        name: "senha",
        kind: FakeKind::Text,
        example: "Xk7mQp2vLd9R",
        generate: senha,
    },
    FakeKey {
        name: "telefone",
        kind: FakeKind::Text,
        example: "(11) 3456-7890",
        generate: telefone,
    },
    FakeKey {
        name: "celular",
        kind: FakeKind::Text,
        example: "(11) 91234-5678",
        generate: celular,
    },
    FakeKey {
        name: "cpf",
        kind: FakeKind::Text,
        example: "529.982.247-25",
        generate: cpf,
    },
    FakeKey {
        name: "cnpj",
        kind: FakeKind::Text,
        example: "11.222.333/0001-81",
        generate: cnpj,
    },
    FakeKey {
        name: "rg",
        kind: FakeKind::Text,
        example: "12.345.678-9",
        generate: rg,
    },
    FakeKey {
        name: "cep",
        kind: FakeKind::Text,
        example: "01310-100",
        generate: cep,
    },
    FakeKey {
        name: "rua",
        kind: FakeKind::Text,
        example: "Rua das Flores",
        generate: rua,
    },
    FakeKey {
        name: "numero",
        kind: FakeKind::Text,
        example: "123",
        generate: numero,
    },
    FakeKey {
        name: "bairro",
        kind: FakeKind::Text,
        example: "Centro",
        generate: bairro,
    },
    FakeKey {
        name: "cidade",
        kind: FakeKind::Text,
        example: "São Paulo",
        generate: cidade,
    },
    FakeKey {
        name: "estado",
        kind: FakeKind::Text,
        example: "São Paulo",
        generate: estado,
    },
    FakeKey {
        name: "uf",
        kind: FakeKind::Text,
        example: "SP",
        generate: uf,
    },
    FakeKey {
        name: "pais",
        kind: FakeKind::Text,
        example: "Brasil",
        generate: pais,
    },
    FakeKey {
        name: "endereco",
        kind: FakeKind::Text,
        example: "Rua das Flores, 123 - Centro, São Paulo",
        generate: endereco,
    },
    FakeKey {
        name: "empresa",
        kind: FakeKind::Text,
        example: "Exemplo Ltda",
        generate: empresa,
    },
    FakeKey {
        name: "cargo",
        kind: FakeKind::Text,
        example: "Analista de sistemas",
        generate: cargo,
    },
    FakeKey {
        name: "data",
        kind: FakeKind::Text,
        example: "15/03/2026",
        generate: data,
    },
    FakeKey {
        name: "data_passada",
        kind: FakeKind::Text,
        example: "10/01/2025",
        generate: data_passada,
    },
    FakeKey {
        name: "data_futura",
        kind: FakeKind::Text,
        example: "20/06/2027",
        generate: data_futura,
    },
    FakeKey {
        name: "data_nascimento",
        kind: FakeKind::Text,
        example: "05/08/1990",
        generate: data_nascimento,
    },
    FakeKey {
        name: "hora",
        kind: FakeKind::Text,
        example: "14:30:00",
        generate: hora,
    },
    FakeKey {
        name: "data_hora",
        kind: FakeKind::Text,
        example: "15/03/2026 14:30:00",
        generate: data_hora,
    },
    FakeKey {
        name: "timestamp",
        kind: FakeKind::Number,
        example: "1773585000",
        generate: timestamp,
    },
    FakeKey {
        name: "inteiro",
        kind: FakeKind::Number,
        example: "42",
        generate: inteiro,
    },
    FakeKey {
        name: "decimal",
        kind: FakeKind::Number,
        example: "3.14",
        generate: decimal,
    },
    FakeKey {
        name: "preco",
        kind: FakeKind::Number,
        example: "19.90",
        generate: preco,
    },
    FakeKey {
        name: "booleano",
        kind: FakeKind::Boolean,
        example: "true",
        generate: booleano,
    },
    FakeKey {
        name: "uuid",
        kind: FakeKind::Text,
        example: "3f2b8c1e-9a4d-4e6f-8b2a-1c3d5e7f9a0b",
        generate: uuid,
    },
    FakeKey {
        name: "palavra",
        kind: FakeKind::Text,
        example: "casa",
        generate: palavra,
    },
    FakeKey {
        name: "frase",
        kind: FakeKind::Text,
        example: "A casa azul fica perto do rio.",
        generate: frase,
    },
    FakeKey {
        name: "paragrafo",
        kind: FakeKind::Text,
        example: "A casa azul fica perto do rio. O rio corre devagar entre as pedras.",
        generate: paragrafo,
    },
    FakeKey {
        name: "url",
        kind: FakeKind::Text,
        example: "https://example.com/casa",
        generate: url,
    },
    FakeKey {
        name: "dominio",
        kind: FakeKind::Text,
        example: "casa.test",
        generate: dominio,
    },
    FakeKey {
        name: "ipv4",
        kind: FakeKind::Text,
        example: "203.0.113.10",
        generate: ipv4,
    },
    FakeKey {
        name: "ipv6",
        kind: FakeKind::Text,
        example: "2001:db8:0:0:0:0:0:1",
        generate: ipv6,
    },
    FakeKey {
        name: "mac",
        kind: FakeKind::Text,
        example: "02:1A:2B:3C:4D:5E",
        generate: mac,
    },
    FakeKey {
        name: "cor_hex",
        kind: FakeKind::Text,
        example: "#3B82F6",
        generate: cor_hex,
    },
    FakeKey {
        name: "user_agent",
        kind: FakeKind::Text,
        example: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36",
        generate: user_agent,
    },
    FakeKey {
        name: "cartao_credito",
        kind: FakeKind::Text,
        example: "4111111111111111",
        generate: cartao_credito,
    },
    FakeKey {
        name: "placa",
        kind: FakeKind::Text,
        example: "ABC1D23",
        generate: placa,
    },
    FakeKey {
        name: "latitude",
        kind: FakeKind::Number,
        example: "-23.550520",
        generate: latitude,
    },
    FakeKey {
        name: "longitude",
        kind: FakeKind::Number,
        example: "-46.633308",
        generate: longitude,
    },
];

// Sorteio: o gerador da própria crate `fake`.

fn random() -> u64 {
    Faker.fake()
}

fn below(limit: u64) -> u64 {
    random() % limit
}

fn pick<'a>(items: &[&'a str]) -> &'a str {
    items[below(items.len() as u64) as usize]
}

fn digit() -> u32 {
    below(10) as u32
}

fn digits(count: usize) -> Vec<u32> {
    (0..count).map(|_| digit()).collect()
}

fn text_of(digits: &[u32]) -> String {
    digits.iter().map(|d| char::from(b'0' + *d as u8)).collect()
}

fn letter() -> char {
    char::from(b'A' + below(26) as u8)
}

/// Dígito verificador de CPF e CNPJ: `weights` aplicados aos dígitos já existentes.
fn check_digit(digits: &[u32], weights: &[u32]) -> u32 {
    let sum: u32 = digits.iter().zip(weights).map(|(d, w)| d * w).sum();
    let rest = sum % 11;
    if rest < 2 { 0 } else { 11 - rest }
}

/// Tempo atual em segundos desde 1970, em UTC.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Instante sorteado a até `span` segundos de agora, para cada ocorrência sair diferente.
fn around_now(span: i64) -> i64 {
    now() + below(2 * span as u64) as i64 - span
}

const DAY: i64 = 86_400;
const YEAR: i64 = 365 * DAY;

/// Data civil (ano, mês, dia) de um número de dias desde 1970-01-01 (Howard Hinnant).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn date_at(seconds: i64) -> String {
    let (year, month, day) = civil(seconds.div_euclid(DAY));
    format!("{day:02}/{month:02}/{year:04}")
}

fn time_at(seconds: i64) -> String {
    let of_day = seconds.rem_euclid(DAY);
    format!(
        "{:02}:{:02}:{:02}",
        of_day / 3_600,
        of_day / 60 % 60,
        of_day % 60
    )
}

/// Remove acentos e tudo o que não for letra ou dígito ASCII; vazio vira `pessoa`.
fn slug(text: &str) -> String {
    let slug: String = text
        .to_lowercase()
        .chars()
        .filter_map(|ch| match ch {
            'a'..='z' | '0'..='9' => Some(ch),
            'á' | 'à' | 'â' | 'ã' | 'ä' => Some('a'),
            'é' | 'è' | 'ê' | 'ë' => Some('e'),
            'í' | 'ì' | 'î' | 'ï' => Some('i'),
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => Some('o'),
            'ú' | 'ù' | 'û' | 'ü' => Some('u'),
            'ç' => Some('c'),
            'ñ' => Some('n'),
            _ => None,
        })
        .collect();
    if slug.is_empty() {
        "pessoa".to_owned()
    } else {
        slug
    }
}

// Pessoa.

fn nome() -> String {
    Name(PT_BR).fake()
}

fn primeiro_nome() -> String {
    FirstName(PT_BR).fake()
}

fn sobrenome() -> String {
    LastName(PT_BR).fake()
}

fn email() -> String {
    let first: String = FirstName(PT_BR).fake();
    let last: String = LastName(PT_BR).fake();
    format!("{}.{}@example.com", slug(&first), slug(&last))
}

fn usuario() -> String {
    let first: String = FirstName(PT_BR).fake();
    format!("{}{}", slug(&first), text_of(&digits(3)))
}

fn senha() -> String {
    const CHARS: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789!@#%";
    (0..12)
        .map(|_| char::from(CHARS[below(CHARS.len() as u64) as usize]))
        .collect()
}

fn telefone() -> String {
    PhoneNumber(PT_BR).fake()
}

fn celular() -> String {
    CellNumber(PT_BR).fake()
}

/// CPF com dígitos verificadores válidos, formatado como `000.000.000-00`.
fn cpf() -> String {
    loop {
        let mut all = digits(9);
        let first = check_digit(&all, &[10, 9, 8, 7, 6, 5, 4, 3, 2]);
        all.push(first);
        let second = check_digit(&all, &[11, 10, 9, 8, 7, 6, 5, 4, 3, 2]);
        all.push(second);
        // Sequências iguais passam na conta, mas nenhum CPF real as tem.
        if all.iter().all(|d| *d == all[0]) {
            continue;
        }
        let text = text_of(&all);
        return format!(
            "{}.{}.{}-{}",
            &text[0..3],
            &text[3..6],
            &text[6..9],
            &text[9..11]
        );
    }
}

/// CNPJ com dígitos verificadores válidos, na filial `0001`, formatado como `00.000.000/0001-00`.
fn cnpj() -> String {
    let mut all = digits(8);
    all.extend([0, 0, 0, 1]);
    let first = check_digit(&all, &[5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]);
    all.push(first);
    let second = check_digit(&all, &[6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]);
    all.push(second);
    let text = text_of(&all);
    format!(
        "{}.{}.{}/{}-{}",
        &text[0..2],
        &text[2..5],
        &text[5..8],
        &text[8..12],
        &text[12..14]
    )
}

fn rg() -> String {
    let all = text_of(&digits(8));
    format!("{}.{}.{}-{}", &all[0..2], &all[2..5], &all[5..8], digit())
}

// Endereço.

fn cep() -> String {
    let all = text_of(&digits(8));
    format!("{}-{}", &all[0..5], &all[5..8])
}

fn rua() -> String {
    StreetName(PT_BR).fake()
}

fn numero() -> String {
    BuildingNumber(PT_BR).fake()
}

fn bairro() -> String {
    pick(&BAIRROS).to_owned()
}

/// Nome do estado, na mesma ordem de `UFS`.
fn estado() -> String {
    UFS[below(UFS.len() as u64) as usize].1.to_owned()
}

fn uf() -> String {
    UFS[below(UFS.len() as u64) as usize].0.to_owned()
}

fn endereco() -> String {
    format!("{}, {} - {}, {}", rua(), numero(), bairro(), cidade())
}

fn empresa() -> String {
    let last: String = LastName(PT_BR).fake();
    format!("{last} {}", pick(&SUFIXOS_EMPRESA))
}

fn cidade() -> String {
    pick(&CIDADES).to_owned()
}

fn pais() -> String {
    pick(&PAISES).to_owned()
}

fn cargo() -> String {
    pick(&CARGOS).to_owned()
}

// Datas e horas, em UTC.

/// Data a até um ano de hoje, antes ou depois.
fn data() -> String {
    date_at(around_now(YEAR))
}

fn data_passada() -> String {
    date_at(now() - (1 + below(3_650) as i64) * DAY)
}

fn data_futura() -> String {
    date_at(now() + (1 + below(3_650) as i64) * DAY)
}

/// Entre 18 e 80 anos atrás; 366 dias por ano garantem que ninguém saia com menos de 18.
fn data_nascimento() -> String {
    date_at(now() - (18 * 366 + below(62 * 365) as i64) * DAY)
}

/// Hora do dia, sorteada.
fn hora() -> String {
    time_at(below(DAY as u64) as i64)
}

fn data_hora() -> String {
    let at = around_now(YEAR);
    format!("{} {}", date_at(at), time_at(at))
}

fn timestamp() -> String {
    around_now(YEAR).to_string()
}

// Números e booleanos.

fn inteiro() -> String {
    below(10_000).to_string()
}

fn decimal() -> String {
    format!("{}.{:02}", below(1_000), below(100))
}

fn preco() -> String {
    format!("{}.{:02}", 1 + below(500), below(100))
}

fn booleano() -> String {
    (below(2) == 0).to_string()
}

// Texto e rede.

/// UUID versão 4, com os bits de versão e de variante.
fn uuid() -> String {
    let mut bytes = [0_u8; 16];
    for byte in &mut bytes {
        *byte = below(256) as u8;
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut hex = String::with_capacity(32);
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("escrever em String");
    }
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn palavra() -> String {
    pick(&PALAVRAS).to_owned()
}

fn frase() -> String {
    let count = 4 + below(4) as usize;
    let words: Vec<&str> = (0..count).map(|_| pick(&PALAVRAS)).collect();
    let mut text = words.join(" ");
    text[..1].make_ascii_uppercase();
    text.push('.');
    text
}

fn paragrafo() -> String {
    let count = 3 + below(2) as usize;
    (0..count).map(|_| frase()).collect::<Vec<_>>().join(" ")
}

/// Domínio reservado para exemplos (`example.com`).
fn url() -> String {
    format!("https://example.com/{}", palavra())
}

fn dominio() -> String {
    format!("{}.test", palavra())
}

/// Faixa 203.0.113.0/24, reservada para documentação.
fn ipv4() -> String {
    format!("203.0.113.{}", 1 + below(254))
}

/// Prefixo 2001:db8::/32, reservado para documentação.
fn ipv6() -> String {
    let group = || format!("{:x}", below(0x1_0000));
    format!(
        "2001:db8:{}:{}:{}:{}:{}:{}",
        group(),
        group(),
        group(),
        group(),
        group(),
        group()
    )
}

/// MAC com o bit de endereço local ligado, que não colide com fabricantes.
fn mac() -> String {
    let mut bytes = [0x02_u8, 0, 0, 0, 0, 0];
    for byte in &mut bytes[1..] {
        *byte = below(256) as u8;
    }
    let mut text = String::with_capacity(17);
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 {
            text.push(':');
        }
        write!(text, "{byte:02X}").expect("escrever em String");
    }
    text
}

fn cor_hex() -> String {
    format!("#{:06X}", below(0x100_0000))
}

fn user_agent() -> String {
    UserAgent(EN).fake()
}

/// Prefixo de número de teste publicado (Visa, Mastercard e Amex) e tamanho total.
const CARTOES: &[(&str, usize)] = &[("411111", 16), ("555555", 16), ("378282", 15)];

/// Número com prefixo de teste e dígito de Luhn válido.
fn cartao_credito() -> String {
    let (prefix, length) = CARTOES[below(CARTOES.len() as u64) as usize];
    let mut payload: Vec<u32> = prefix.bytes().map(|b| u32::from(b - b'0')).collect();
    payload.extend(digits(length - prefix.len() - 1));
    // Luhn: o dígito verificador ocupa a posição 0 a partir da direita.
    let sum: u32 = payload
        .iter()
        .rev()
        .enumerate()
        .map(|(index, &value)| {
            if index % 2 == 0 {
                let doubled = value * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                value
            }
        })
        .sum();
    payload.push((10 - sum % 10) % 10);
    text_of(&payload)
}

/// Placa no padrão Mercosul: `AAA1A23`.
fn placa() -> String {
    format!(
        "{}{}{}{}{}{}{}",
        letter(),
        letter(),
        letter(),
        digit(),
        letter(),
        digit(),
        digit()
    )
}

fn latitude() -> String {
    format!("{:.6}", below(180_000_000) as f64 / 1_000_000.0 - 90.0)
}

fn longitude() -> String {
    format!("{:.6}", below(360_000_000) as f64 / 1_000_000.0 - 180.0)
}

// Tabelas em português, para o que a localidade pt_BR da crate não traz.

/// Cidades brasileiras, para `cidade`.
const CIDADES: [&str; 20] = [
    "São Paulo",
    "Rio de Janeiro",
    "Belo Horizonte",
    "Salvador",
    "Brasília",
    "Fortaleza",
    "Curitiba",
    "Recife",
    "Porto Alegre",
    "Manaus",
    "Belém",
    "Goiânia",
    "Campinas",
    "São Luís",
    "Florianópolis",
    "Vitória",
    "Natal",
    "Cuiabá",
    "Campo Grande",
    "Teresina",
];

/// Países em português, para `pais`.
const PAISES: [&str; 24] = [
    "Brasil",
    "Portugal",
    "Argentina",
    "Chile",
    "Uruguai",
    "Paraguai",
    "Bolívia",
    "Peru",
    "Colômbia",
    "Venezuela",
    "Equador",
    "Estados Unidos",
    "Canadá",
    "México",
    "França",
    "Alemanha",
    "Itália",
    "Espanha",
    "Japão",
    "China",
    "Índia",
    "Austrália",
    "Reino Unido",
    "Noruega",
];

/// Sufixos de nome de empresa, depois do sobrenome.
const SUFIXOS_EMPRESA: [&str; 5] = [
    "Ltda",
    "S.A.",
    "e Filhos",
    "e Associados",
    "Comércio e Serviços",
];

const BAIRROS: [&str; 10] = [
    "Centro",
    "Jardim América",
    "Vila Nova",
    "Boa Vista",
    "Santa Cruz",
    "São José",
    "Alto da Boa Vista",
    "Parque das Flores",
    "Bela Vista",
    "Liberdade",
];

const CARGOS: [&str; 12] = [
    "Analista de sistemas",
    "Assistente administrativo",
    "Engenheiro de software",
    "Gerente de projetos",
    "Professor",
    "Médico",
    "Advogado",
    "Contador",
    "Designer",
    "Vendedor",
    "Enfermeiro",
    "Coordenador",
];

/// Sigla e nome das 27 unidades federativas.
const UFS: [(&str, &str); 27] = [
    ("AC", "Acre"),
    ("AL", "Alagoas"),
    ("AP", "Amapá"),
    ("AM", "Amazonas"),
    ("BA", "Bahia"),
    ("CE", "Ceará"),
    ("DF", "Distrito Federal"),
    ("ES", "Espírito Santo"),
    ("GO", "Goiás"),
    ("MA", "Maranhão"),
    ("MT", "Mato Grosso"),
    ("MS", "Mato Grosso do Sul"),
    ("MG", "Minas Gerais"),
    ("PA", "Pará"),
    ("PB", "Paraíba"),
    ("PR", "Paraná"),
    ("PE", "Pernambuco"),
    ("PI", "Piauí"),
    ("RJ", "Rio de Janeiro"),
    ("RN", "Rio Grande do Norte"),
    ("RS", "Rio Grande do Sul"),
    ("RO", "Rondônia"),
    ("RR", "Roraima"),
    ("SC", "Santa Catarina"),
    ("SP", "São Paulo"),
    ("SE", "Sergipe"),
    ("TO", "Tocantins"),
];

/// Palavras sem acento, para o texto de exemplo.
const PALAVRAS: [&str; 24] = [
    "casa", "rio", "sol", "livro", "mesa", "janela", "caminho", "flor", "nuvem", "pedra", "vento",
    "campo", "jardim", "estrela", "ponte", "cidade", "praia", "montanha", "chuva", "floresta",
    "lua", "mar", "porta", "tempo",
];
