//! Sugestões do editor de scripts: o que aparece depois de `env.`, `req.`, `res.` e `faker.`, e
//! no começo de um nome de topo. Aqui só há texto; quem chama junta as variáveis em vigor.

use std::ops::Range;

use myhttp_core::FAKE_KEYS;

/// Onde o cursor está: no começo de um nome de topo, ou depois de um destes objetos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptScope {
    Top,
    Env,
    Req,
    Res,
    Faker,
}

/// O trecho em volta do cursor que um script de sugestão pode trocar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptFragment {
    pub scope: ScriptScope,
    /// O que já foi digitado da palavra, até o cursor.
    pub query: String,
    /// A palavra inteira em volta do cursor, em bytes: é o que a escolha troca.
    pub word: Range<usize>,
    /// Posição do ponto que liga o objeto à palavra; ausente no começo de um nome de topo.
    pub dot: Option<usize>,
}

/// Um item sugerido: o nome que entra no texto e uma descrição curta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptItem {
    pub label: String,
    pub detail: &'static str,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Se `name` pode ser escrito depois do ponto, como em `env.nome`.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| !c.is_ascii_digit() && is_ident(c))
        && chars.all(is_ident)
}

/// Compara o começo do nome sem diferenciar maiúsculas.
pub fn starts_with_ignore_case(label: &str, query: &str) -> bool {
    label.to_lowercase().starts_with(&query.to_lowercase())
}

/// Os itens que a lista mostra para o trecho. O item exato vai primeiro, porque Enter aceita o
/// primeiro. Com o nome inteiro digitado, a lista fecha e Enter quebra a linha, como nos nomes de
/// cabeçalho. Em `faker`, ela só fecha se o item não acrescentaria `()` e se nenhuma outra chave
/// começa igual: `faker.nome` continua aberta para completar os parênteses. A pedido (Ctrl+Espaço),
/// a lista não fecha por nome exato.
pub fn listed<T>(
    items: Vec<T>,
    text: &str,
    fragment: &ScriptFragment,
    on_demand: bool,
    label: impl Fn(&T) -> &str,
) -> Vec<T> {
    let query = fragment.query.as_str();
    let is_exact = |item: &T| label(item).trim_end_matches("()") == query;
    if !on_demand && items.iter().any(&is_exact) {
        let adds_parens = !text[fragment.word.end..].starts_with('(');
        let shares_start = items
            .iter()
            .any(|item| !is_exact(item) && starts_with_ignore_case(label(item), query));
        let keeps_open = fragment.scope == ScriptScope::Faker && (adds_parens || shares_start);
        if !keeps_open {
            return Vec::new();
        }
    }
    let mut shown: Vec<T> = items
        .into_iter()
        .filter(|item| starts_with_ignore_case(label(item), query))
        .collect();
    shown.sort_by_key(|item| !is_exact(item));
    shown
}

/// Modo em que o lexador está. A pilha tem um quadro por modo aninhado, como `${` dentro de
/// um template.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Code,
    Quoted(char),
    Template,
    Line,
    Block,
    Regex { class: bool },
}

#[derive(Clone, Copy)]
struct Frame {
    mode: Mode,
    /// Chaves abertas no código deste quadro. Um `}` com zero fecha um `${`.
    depth: usize,
}

impl Frame {
    fn new(mode: Mode) -> Self {
        Self { mode, depth: 0 }
    }
}

/// Depois destes caracteres (ou no começo), uma barra inicia uma expressão regular, e não uma
/// divisão.
fn regex_allowed(prev: Option<char>) -> bool {
    prev.is_none_or(|c| "(,=:[!&|?{};+-*%<>~^".contains(c))
}

/// Se o texto antes do cursor termina dentro de string, template, comentário ou regex.
fn in_text(text: &str, cursor: usize) -> bool {
    let code: Vec<char> = text[..cursor].chars().collect();
    let mut frames = vec![Frame::new(Mode::Code)];
    let mut prev: Option<char> = None;
    let mut i = 0;
    while i < code.len() {
        let c = code[i];
        let next = code.get(i + 1).copied();
        let mode = frames.last().map_or(Mode::Code, |frame| frame.mode);
        // Quantos caracteres além do atual este passo consome.
        let mut skip = 0;
        match mode {
            Mode::Code => match c {
                '\'' | '"' => {
                    frames.push(Frame::new(Mode::Quoted(c)));
                    prev = Some(c);
                }
                '`' => {
                    frames.push(Frame::new(Mode::Template));
                    prev = Some(c);
                }
                '/' if next == Some('/') => {
                    frames.push(Frame::new(Mode::Line));
                    skip = 1;
                }
                '/' if next == Some('*') => {
                    frames.push(Frame::new(Mode::Block));
                    skip = 1;
                }
                '/' if regex_allowed(prev) => frames.push(Frame::new(Mode::Regex { class: false })),
                '/' => prev = Some(c),
                '{' => {
                    if let Some(frame) = frames.last_mut() {
                        frame.depth += 1;
                    }
                    prev = Some(c);
                }
                '}' if frames.len() > 1 && frames.last().is_some_and(|f| f.depth == 0) => {
                    // Fecha o `${` e volta ao template que o abriu.
                    frames.pop();
                }
                '}' => {
                    if let Some(frame) = frames.last_mut() {
                        frame.depth = frame.depth.saturating_sub(1);
                    }
                    prev = Some(c);
                }
                c if c.is_whitespace() => {}
                c => prev = Some(c),
            },
            Mode::Quoted(quote) => match c {
                '\\' => skip = 1,
                // Aspas sem fechamento acabam na quebra de linha.
                '\n' => {
                    frames.pop();
                }
                c if c == quote => {
                    frames.pop();
                    prev = Some(quote);
                }
                _ => {}
            },
            Mode::Template => match c {
                '\\' => skip = 1,
                '`' => {
                    frames.pop();
                    prev = Some(c);
                }
                '$' if next == Some('{') => {
                    frames.push(Frame::new(Mode::Code));
                    skip = 1;
                }
                _ => {}
            },
            Mode::Line => {
                if c == '\n' {
                    frames.pop();
                }
            }
            Mode::Block => {
                if c == '*' && next == Some('/') {
                    frames.pop();
                    skip = 1;
                }
            }
            Mode::Regex { class } => match c {
                '\\' => skip = 1,
                '\n' => {
                    frames.pop();
                }
                '[' | ']' => {
                    if let Some(frame) = frames.last_mut() {
                        frame.mode = Mode::Regex { class: c == '[' };
                    }
                }
                '/' if !class => {
                    frames.pop();
                    prev = Some(')');
                }
                _ => {}
            },
        }
        i += 1 + skip;
    }
    frames.last().is_some_and(|frame| frame.mode != Mode::Code)
}

/// O trecho de sugestão em volta do cursor, ou `None` se nada deve ser sugerido. Em `after`, `res`
/// também é um objeto; antes do envio ele não existe. A pedido (Ctrl+Espaço), o começo de um nome
/// de topo sem letras também vale, como no editor vazio. Dentro de texto e comentário, nada vale.
pub fn fragment(text: &str, cursor: usize, after: bool, on_demand: bool) -> Option<ScriptFragment> {
    if cursor > text.len() || !text.is_char_boundary(cursor) || in_text(text, cursor) {
        return None;
    }
    let word_start = text[..cursor]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_ident(c))
        .last()
        .map_or(cursor, |(index, _)| index);
    let word_end = text[cursor..]
        .char_indices()
        .take_while(|&(_, c)| is_ident(c))
        .last()
        .map_or(cursor, |(index, c)| cursor + index + c.len_utf8());
    let query = text[word_start..cursor].to_owned();
    if query.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let word = word_start..word_end;
    if !text[..word_start].ends_with('.') {
        // Nome de topo: precisa de pelo menos uma letra, para não abrir a lista em cada linha.
        // A pedido, a lista abre mesmo sem letra nenhuma.
        return (on_demand || !query.is_empty()).then_some(ScriptFragment {
            scope: ScriptScope::Top,
            query,
            word,
            dot: None,
        });
    }
    let dot = word_start - 1;
    let object_start = text[..dot]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_ident(c))
        .last()
        .map_or(dot, |(index, _)| index);
    // `meuenv.` e `res.body.env.` não são o objeto `env`: o que vem antes precisa ser outro começo.
    if object_start == dot || text[..object_start].ends_with('.') {
        return None;
    }
    let scope = match &text[object_start..dot] {
        "env" => ScriptScope::Env,
        "req" => ScriptScope::Req,
        "res" if after => ScriptScope::Res,
        "faker" => ScriptScope::Faker,
        _ => return None,
    };
    Some(ScriptFragment {
        scope,
        query,
        word,
        dot: Some(dot),
    })
}

fn item(label: &str, detail: &'static str) -> ScriptItem {
    ScriptItem {
        label: label.to_owned(),
        detail,
    }
}

/// Os itens que não vêm das variáveis: nomes de topo, propriedades de `req` e `res` e as chaves
/// de `faker`. As variáveis em vigor são da janela, e `env` não tem itens fixos.
pub fn static_items(scope: ScriptScope, after: bool) -> Vec<ScriptItem> {
    match scope {
        ScriptScope::Top => {
            let mut items = vec![
                item("env", "variáveis em vigor"),
                item("req", "requisição antes do envio"),
            ];
            if after {
                items.push(item("res", "resposta recebida"));
            }
            items.extend([
                item("teste", "registra um teste"),
                item("faker", "dados falsos"),
                item("console.log", "registra uma linha"),
            ]);
            items
        }
        ScriptScope::Req => vec![
            item("method", "verbo HTTP"),
            item("url", "URL com a consulta"),
            item("headers", "cabeçalhos ativos"),
            item("body", "objeto JSON ou texto"),
        ],
        ScriptScope::Res => vec![
            item("status", "código HTTP"),
            item("headers", "cabeçalhos recebidos"),
            item("body", "objeto JSON ou texto"),
            item("text", "texto cru"),
            item("tempo", "milissegundos até a resposta"),
        ],
        ScriptScope::Faker => FAKE_KEYS
            .iter()
            .map(|key| ScriptItem {
                label: format!("{}()", key.name),
                detail: key.example,
            })
            .collect(),
        ScriptScope::Env => Vec::new(),
    }
}

/// O que substitui o trecho do fragmento quando `label` é escolhido, e o texto que entra.
/// `env` com nome que não é identificador vira `env["nome"]`, trocando também o ponto. Em
/// `faker`, o `()` não se duplica se já houver parênteses depois do cursor.
pub fn replacement(text: &str, fragment: &ScriptFragment, label: &str) -> (Range<usize>, String) {
    let word = fragment.word.clone();
    match (fragment.scope, fragment.dot) {
        (ScriptScope::Env, Some(dot)) if !is_identifier(label) => {
            let quoted = serde_json::to_string(label).unwrap_or_else(|_| format!("\"{label}\""));
            (dot..word.end, format!("[{quoted}]"))
        }
        (ScriptScope::Faker, _) => {
            let name = label.strip_suffix("()").unwrap_or(label);
            if text[word.end..].starts_with('(') {
                (word, name.to_owned())
            } else {
                (word, label.to_owned())
            }
        }
        _ => (word, label.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ScriptFragment, ScriptScope, fragment, is_identifier, replacement, starts_with_ignore_case,
        static_items,
    };

    /// O fragmento para o cursor no fim do texto, ou `None`.
    fn at_end(text: &str, after: bool) -> Option<ScriptFragment> {
        fragment(text, text.len(), after, false)
    }

    #[test]
    fn cada_prefixo_abre_o_seu_objeto() {
        let cases = [
            ("env.", ScriptScope::Env),
            ("env.to", ScriptScope::Env),
            ("req.", ScriptScope::Req),
            ("faker.no", ScriptScope::Faker),
            ("res.", ScriptScope::Res),
        ];
        for (text, scope) in cases {
            let found = at_end(text, true).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(found.scope, scope, "{text}");
        }
    }

    #[test]
    fn res_so_existe_depois_da_resposta() {
        assert!(at_end("res.", false).is_none());
        assert!(at_end("res.bo", false).is_none());
        assert_eq!(at_end("res.", true).unwrap().scope, ScriptScope::Res);
    }

    #[test]
    fn a_consulta_e_o_ponto_do_objeto() {
        let found = at_end("env.to", true).unwrap();
        assert_eq!(found.query, "to");
        assert_eq!(found.word, 4..6);
        assert_eq!(found.dot, Some(3));
        let empty = at_end("env.", true).unwrap();
        assert_eq!(empty.query, "");
        assert_eq!(empty.word, 4..4);
    }

    #[test]
    fn nomes_de_topo_precisam_de_uma_letra() {
        let top = at_end("con", true).unwrap();
        assert_eq!(top.scope, ScriptScope::Top);
        assert_eq!(top.query, "con");
        assert_eq!(top.dot, None);
        assert!(at_end("", true).is_none());
        assert!(at_end("linha = ", true).is_none());
        assert!(at_end("1ab", true).is_none());
    }

    #[test]
    fn outro_objeto_ou_nome_colado_nao_sugere() {
        for text in [
            "meuenv.",
            "x.re",
            "res.body.env.",
            "console.",
            "env.1",
            "x?.env.",
        ] {
            assert!(at_end(text, true).is_none(), "{text}");
        }
    }

    #[test]
    fn dentro_de_aspas_ou_comentario_nao_sugere() {
        let cases = [
            r#"x = "env."#,
            "x = 'req.",
            "x = `texto env.",
            "// env.",
            "/* env.",
            r#"x = "a\"env."#,
        ];
        for text in cases {
            assert!(at_end(text, true).is_none(), "{text}");
        }
    }

    #[test]
    fn aspas_sem_fechamento_acabam_na_quebra_de_linha() {
        let found = at_end("x = 'abc\nenv.", true).unwrap();
        assert_eq!(found.scope, ScriptScope::Env);
    }

    #[test]
    fn expressao_dentro_do_template_sugere() {
        let found = at_end("`valor ${env.", true).unwrap();
        assert_eq!(found.scope, ScriptScope::Env);
        assert!(at_end("`${env.a}` + '", true).is_none());
        // Depois de `}` que fecha o `${`, o texto volta a ser do template.
        assert!(at_end("`${ {a: 1}.x } env.", true).is_none());
        assert_eq!(
            at_end("`${ {a: 1}.x } ${env.", true).unwrap().scope,
            ScriptScope::Env
        );
    }

    #[test]
    fn regex_com_aspas_nao_abre_string() {
        let found = at_end(r#"const r = /"/; env."#, true).unwrap();
        assert_eq!(found.scope, ScriptScope::Env);
        // Depois de um valor, a barra é divisão, e a aspa que vem depois abre string.
        assert!(at_end(r#"x = a / "env."#, true).is_none());
    }

    #[test]
    fn comentario_fechado_volta_a_sugerir() {
        let found = at_end("/* oi */ env.", true).unwrap();
        assert_eq!(found.scope, ScriptScope::Env);
    }

    #[test]
    fn cursor_no_meio_da_palavra_guarda_o_que_vem_depois() {
        let text = "env.token = 1";
        let found = fragment(text, "env.to".len(), true, false).unwrap();
        assert_eq!(found.query, "to");
        assert_eq!(found.word, 4..9);
    }

    #[test]
    fn nome_que_nao_e_identificador_vira_colchetes_a_partir_do_ponto() {
        let text = "env.no";
        let fragment = at_end(text, true).unwrap();
        let (range, inserted) = replacement(text, &fragment, "nome com espaço");
        assert_eq!(range, 3..6);
        assert_eq!(inserted, r#"["nome com espaço"]"#);
        let text = "env.";
        let fragment = at_end(text, true).unwrap();
        let (_, inserted) = replacement(text, &fragment, r#"a"b"#);
        assert_eq!(inserted, r#"["a\"b"]"#);
    }

    #[test]
    fn identificador_entra_como_nome_puro() {
        let text = "env.to";
        let fragment = at_end(text, true).unwrap();
        assert_eq!(
            replacement(text, &fragment, "token"),
            (4..6, "token".into())
        );
        assert!(is_identifier("token_2$"));
        assert!(!is_identifier("2x"));
        assert!(!is_identifier(""));
        assert!(!is_identifier("a-b"));
    }

    #[test]
    fn faker_nao_duplica_os_parenteses() {
        let text = "faker.no";
        let fragment = at_end(text, true).unwrap();
        assert_eq!(
            replacement(text, &fragment, "nome()"),
            (6..8, "nome()".into())
        );
        let text = "faker.no()";
        let fragment = fragment_at(text, "faker.no".len());
        assert_eq!(
            replacement(text, &fragment, "nome()"),
            (6..8, "nome".into())
        );
    }

    fn fragment_at(text: &str, cursor: usize) -> ScriptFragment {
        fragment(text, cursor, true, false).unwrap()
    }

    #[test]
    fn topo_sugere_env_req_teste_faker_e_console_log() {
        let labels: Vec<String> = static_items(ScriptScope::Top, false)
            .into_iter()
            .map(|item| item.label)
            .collect();
        assert_eq!(labels, ["env", "req", "teste", "faker", "console.log"]);
        let after: Vec<String> = static_items(ScriptScope::Top, true)
            .into_iter()
            .map(|item| item.label)
            .collect();
        assert!(after.contains(&"res".to_owned()));
    }

    #[test]
    fn propriedades_e_chaves_de_faker_vem_do_contrato() {
        let req: Vec<String> = static_items(ScriptScope::Req, false)
            .into_iter()
            .map(|item| item.label)
            .collect();
        assert_eq!(req, ["method", "url", "headers", "body"]);
        let res: Vec<String> = static_items(ScriptScope::Res, true)
            .into_iter()
            .map(|item| item.label)
            .collect();
        assert_eq!(res, ["status", "headers", "body", "text", "tempo"]);
        let fake = static_items(ScriptScope::Faker, false);
        assert_eq!(fake.len(), myhttp_core::FAKE_KEYS.len());
        assert!(fake.iter().all(|item| item.label.ends_with("()")));
        assert!(static_items(ScriptScope::Env, false).is_empty());
    }

    #[test]
    fn prefixo_ignora_maiusculas() {
        assert!(starts_with_ignore_case("Token", "to"));
        assert!(starts_with_ignore_case("token", ""));
        assert!(!starts_with_ignore_case("token", "en"));
    }

    /// Os itens que a lista mostra para os itens dados, com o cursor no fim do texto.
    fn shown(text: &str, items: &[&str]) -> Vec<String> {
        let fragment = at_end(text, true).unwrap();
        let items = items.iter().map(|item| (*item).to_owned()).collect();
        super::listed(items, text, &fragment, false, |item| item.as_str())
    }

    /// Os rótulos que a lista de `faker` mostra para o cursor dado.
    fn faker_labels(text: &str, cursor: usize) -> Vec<String> {
        let fragment = fragment(text, cursor, true, false).unwrap();
        super::listed(
            static_items(ScriptScope::Faker, true),
            text,
            &fragment,
            false,
            |item| item.label.as_str(),
        )
        .into_iter()
        .map(|item| item.label)
        .collect()
    }

    #[test]
    fn item_exato_fecha_a_lista_para_o_enter_quebrar_a_linha() {
        // `token` é um item inteiro: sem lista, Enter não aceita `token2`.
        assert!(shown("env.token", &["token", "token2"]).is_empty());
        // Sem item exato, filtra pelo começo, sem diferenciar maiúsculas.
        assert_eq!(
            shown("env.TOK", &["token", "Token2", "outro"]),
            ["token", "Token2"]
        );
        assert_eq!(shown("env.", &["token", "outro"]), ["token", "outro"]);
    }

    #[test]
    fn faker_nome_digitado_inteiro_continua_aberto_para_completar_os_parenteses() {
        assert_eq!(faker_labels("faker.nome", 10), ["nome()"]);
        assert_eq!(faker_labels("faker.data", 10).first().unwrap(), "data()");
    }

    #[test]
    fn faker_com_parenteses_depois_do_cursor_fecha_sem_outras_chaves() {
        // `nome` não tem outra chave com o mesmo começo: Enter quebra a linha.
        assert!(faker_labels("faker.nome()", 10).is_empty());
        // `data` tem `data_passada` e outras: a lista continua aberta, com `data()` primeiro.
        let data = faker_labels("faker.data()", 10);
        assert_eq!(data.first().unwrap(), "data()");
        assert!(data.contains(&"data_hora()".to_owned()));
    }

    #[test]
    fn faker_item_exato_e_o_primeiro_para_todas_as_chaves() {
        for key in myhttp_core::FAKE_KEYS {
            let text = format!("faker.{}", key.name);
            let labels = faker_labels(&text, text.len());
            assert_eq!(labels.first(), Some(&format!("{}()", key.name)), "{text}");
        }
    }

    /// O trecho a pedido (Ctrl+Espaço) para o cursor no fim do texto, ou `None`.
    fn asked_at_end(text: &str, after: bool) -> Option<ScriptFragment> {
        fragment(text, text.len(), after, true)
    }

    /// Os itens que a lista a pedido mostra para os itens dados, com o cursor no fim do texto.
    fn asked_shown(text: &str, items: &[&str]) -> Vec<String> {
        let fragment = asked_at_end(text, true).unwrap();
        let items = items.iter().map(|item| (*item).to_owned()).collect();
        super::listed(items, text, &fragment, true, |item| item.as_str())
    }

    #[test]
    fn a_pedido_abre_o_topo_vazio_e_a_automatica_continua_fechada() {
        for text in ["", "linha = ", "x;\n  "] {
            let found = asked_at_end(text, true).unwrap_or_else(|| panic!("{text:?}"));
            assert_eq!(found.scope, ScriptScope::Top, "{text:?}");
            assert_eq!(found.query, "", "{text:?}");
            assert_eq!(found.word, text.len()..text.len(), "{text:?}");
            assert!(at_end(text, true).is_none(), "{text:?}");
        }
    }

    #[test]
    fn a_pedido_no_topo_vazio_insere_o_nome_sem_apagar_nada() {
        let text = "";
        let fragment = asked_at_end(text, true).unwrap();
        assert_eq!(replacement(text, &fragment, "env"), (0..0, "env".into()));
        let text = "x = ";
        let fragment = asked_at_end(text, true).unwrap();
        assert_eq!(replacement(text, &fragment, "req"), (4..4, "req".into()));
    }

    #[test]
    fn a_pedido_no_topo_vazio_lista_os_nomes_de_topo_em_ordem() {
        let fragment = asked_at_end("", true).unwrap();
        let labels: Vec<String> = super::listed(
            static_items(ScriptScope::Top, true),
            "",
            &fragment,
            true,
            |item| item.label.as_str(),
        )
        .into_iter()
        .map(|item| item.label)
        .collect();
        assert_eq!(
            labels,
            ["env", "req", "res", "teste", "faker", "console.log"]
        );
    }

    #[test]
    fn a_pedido_nao_fecha_pelo_nome_exato() {
        // Automática: `token` inteiro fecha a lista. A pedido, ela continua, com o exato primeiro.
        assert!(shown("env.token", &["token", "token2"]).is_empty());
        assert_eq!(
            asked_shown("env.token", &["token", "token2"]),
            ["token", "token2"]
        );
        assert_eq!(asked_shown("env.", &["token", "outro"]), ["token", "outro"]);
    }

    #[test]
    fn a_pedido_nao_sugere_dentro_de_texto_comentario_ou_objeto_desconhecido() {
        for text in ["x = \"", "x = 'env.", "// ", "/* ", "meuenv.", "1ab"] {
            assert!(asked_at_end(text, true).is_none(), "{text:?}");
        }
        assert!(asked_at_end("res.", false).is_none());
        assert_eq!(asked_at_end("res.", true).unwrap().scope, ScriptScope::Res);
    }

    #[test]
    fn a_pedido_no_objeto_mostra_os_itens_inteiros() {
        assert_eq!(asked_shown("req.", &["method", "url"]), ["method", "url"]);
        let labels = {
            let fragment = fragment("faker.", 6, true, true).unwrap();
            super::listed(
                static_items(ScriptScope::Faker, true),
                "faker.",
                &fragment,
                true,
                |item| item.label.as_str(),
            )
        };
        assert_eq!(labels.len(), myhttp_core::FAKE_KEYS.len());
    }
}
