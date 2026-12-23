//! Leitor de `text/event-stream` conforme a especificação do HTML.
//!
//! Recebe os bytes em pedaços quaisquer e devolve os eventos completos. Cada evento leva o texto
//! recebido do bloco (`raw`), para que copiar e salvar o corpo mostre o que chegou. Linhas e
//! eventos têm limite de tamanho, para que um servidor que nunca termina um evento não faça a
//! memória crescer.

/// Tamanho máximo dos dados e do texto bruto de um evento. O que passar disso é cortado e o
/// evento fica marcado.
pub const MAX_EVENT_BYTES: usize = 256 * 1024;
/// Tamanho máximo de uma linha. Folga sobre `MAX_EVENT_BYTES` para que um JSON de um evento
/// numa linha só (`data: {...}`) caiba inteiro.
pub const MAX_LINE_BYTES: usize = MAX_EVENT_BYTES + 1024;

const BOM: &[u8] = "\u{feff}".as_bytes();

/// Um evento despachado pelo leitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// Tipo do evento; `message` quando o servidor não enviou `event`.
    pub event: String,
    /// Último `id` recebido até este evento, como manda a especificação. Ausente se nunca houve.
    pub id: Option<String>,
    /// Dados do evento, com as linhas `data` juntadas por `\n`.
    pub data: String,
    /// O texto recebido do bloco: as linhas como chegaram (fim de linha normalizado para `\n`),
    /// com a linha em branco final. Inclui comentários e campos que o evento não usa.
    pub raw: String,
    /// Algum pedaço do evento foi cortado pelos limites.
    pub truncated: bool,
}

/// Leitor incremental. Alimente com `push`; ele devolve os eventos que se completaram.
#[derive(Debug)]
pub struct SseParser {
    /// Bytes da linha que ainda não terminou, até `MAX_LINE_BYTES`.
    line: Vec<u8>,
    /// A linha atual passou do limite: os bytes extras são descartados até o fim dela.
    line_cut: bool,
    /// O último byte foi `\r`: um `\n` logo em seguida é a mesma quebra de linha.
    skip_lf: bool,
    /// Ainda não terminou a primeira linha, onde o BOM pode aparecer.
    first_line: bool,
    event_type: String,
    data: String,
    /// Algum campo `data` foi visto no bloco; sem ele, o bloco não vira evento.
    has_data: bool,
    last_id: Option<String>,
    truncated: bool,
    /// Texto recebido do bloco atual, até `MAX_EVENT_BYTES`.
    raw: String,
    /// O texto do bloco passou do limite: não se guarda mais nada dele.
    raw_cut: bool,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new()
    }
}

impl SseParser {
    pub fn new() -> Self {
        Self {
            line: Vec::new(),
            line_cut: false,
            skip_lf: false,
            first_line: true,
            event_type: String::new(),
            data: String::new(),
            has_data: false,
            last_id: None,
            truncated: false,
            raw: String::new(),
            raw_cut: false,
        }
    }

    /// Fim do corpo: devolve o texto recebido que não formou evento (bloco sem linha em branco,
    /// ou uma linha sem fim) e zera o leitor. Um evento incompleto nunca sai como evento.
    pub fn finish(&mut self) -> String {
        let mut rest = std::mem::take(&mut self.raw);
        if !self.line.is_empty() {
            rest.push_str(&String::from_utf8_lossy(&self.line));
        }
        *self = Self::new();
        rest
    }

    /// Guarda no texto bruto do bloco; passado o limite, marca o evento como cortado.
    fn keep_raw(&mut self, text: &str) {
        if self.raw_cut {
            return;
        }
        let room = MAX_EVENT_BYTES.saturating_sub(self.raw.len());
        let take = text.floor_char_boundary(room);
        self.raw.push_str(&text[..take]);
        if take < text.len() {
            self.raw_cut = true;
            self.truncated = true;
        }
    }

    /// Lê mais bytes do corpo e devolve os eventos que se completaram neles.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        let mut events = Vec::new();
        for &byte in chunk {
            if self.skip_lf {
                self.skip_lf = false;
                if byte == b'\n' {
                    continue;
                }
            }
            match byte {
                b'\r' => {
                    self.finish_line(&mut events);
                    self.skip_lf = true;
                }
                b'\n' => self.finish_line(&mut events),
                _ if self.line.len() < MAX_LINE_BYTES => self.line.push(byte),
                _ => self.line_cut = true,
            }
        }
        events
    }

    fn finish_line(&mut self, events: &mut Vec<SseEvent>) {
        let mut line = std::mem::take(&mut self.line);
        if std::mem::take(&mut self.line_cut) {
            self.truncated = true;
        }
        if std::mem::take(&mut self.first_line) && line.starts_with(BOM) {
            line.drain(..BOM.len());
        }
        let text = String::from_utf8_lossy(&line).into_owned();
        self.keep_raw(&text);
        self.keep_raw("\n");
        if line.is_empty() {
            self.dispatch(events);
            return;
        }
        // Linha com comentário (`:`) é ignorada, e não tem campo.
        if line.first() == Some(&b':') {
            return;
        }
        let (field, value) = match text.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (text.as_str(), ""),
        };
        match field {
            "event" => self.event_type = value.to_owned(),
            "data" => self.push_data(value),
            "id" if !value.contains('\0') => {
                self.last_id = (!value.is_empty()).then(|| value.to_owned());
            }
            // `retry` só mudaria a espera de uma reconexão, que não existe aqui.
            _ => {}
        }
    }

    fn push_data(&mut self, value: &str) {
        self.has_data = true;
        if self.data.len() >= MAX_EVENT_BYTES {
            self.truncated = true;
            return;
        }
        let room = MAX_EVENT_BYTES - self.data.len();
        let take = value.floor_char_boundary(room);
        self.data.push_str(&value[..take]);
        if take < value.len() {
            self.truncated = true;
        }
        self.data.push('\n');
    }

    /// Fim de um bloco: o evento sai só se algum `data` foi visto. Os campos do bloco se zeram.
    fn dispatch(&mut self, events: &mut Vec<SseEvent>) {
        let event_type = std::mem::take(&mut self.event_type);
        let mut data = std::mem::take(&mut self.data);
        let has_data = std::mem::take(&mut self.has_data);
        let truncated = std::mem::take(&mut self.truncated);
        let raw = std::mem::take(&mut self.raw);
        self.raw_cut = false;
        if !has_data {
            // Bloco sem dados (comentário, ou só `event`): o texto dele não vira evento.
            return;
        }
        if data.ends_with('\n') {
            data.pop();
        }
        events.push(SseEvent {
            event: if event_type.is_empty() {
                "message".to_owned()
            } else {
                event_type
            },
            id: self.last_id.clone(),
            data,
            raw,
            truncated,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lê tudo de uma vez e devolve `(evento, dados, id, truncado)` de cada evento.
    fn events(input: &[u8]) -> Vec<(String, String, Option<String>, bool)> {
        SseParser::new()
            .push(input)
            .into_iter()
            .map(|e| (e.event, e.data, e.id, e.truncated))
            .collect()
    }

    fn data(input: &[u8]) -> Vec<String> {
        events(input).into_iter().map(|e| e.1).collect()
    }

    #[test]
    fn evento_simples_usa_message_e_dados_em_varias_linhas() {
        assert_eq!(
            events(b"data: um\ndata: dois\n\n"),
            [("message".into(), "um\ndois".into(), None, false)]
        );
    }

    #[test]
    fn event_e_id_valem_no_despacho_e_o_id_persiste() {
        let out = events(b"event: ping\nid: 7\ndata: a\n\ndata: b\n\n");
        assert_eq!(out[0], ("ping".into(), "a".into(), Some("7".into()), false));
        // `event` zera a cada bloco; `id` persiste, como manda a especificação.
        assert_eq!(
            out[1],
            ("message".into(), "b".into(), Some("7".into()), false)
        );
    }

    #[test]
    fn id_vazio_limpa_e_id_com_nul_e_ignorado() {
        let out = events(b"id: 1\ndata: a\n\nid:\ndata: b\n\nid: x\0y\ndata: c\n\n");
        assert_eq!(out[0].2.as_deref(), Some("1"));
        assert_eq!(out[1].2, None);
        assert_eq!(out[2].2, None);
    }

    #[test]
    fn comentarios_retry_e_campos_desconhecidos_sao_ignorados() {
        let out = data(b": keep-alive\nretry: 3000\nfoo: bar\ndata: x\n\n");
        assert_eq!(out, ["x"]);
    }

    #[test]
    fn sem_dois_pontos_o_campo_tem_valor_vazio_e_so_um_espaco_sai() {
        // `data` sem valor gera um evento com dados vazios; `data:  x` mantém o espaço extra.
        assert_eq!(data(b"data\n\n"), [""]);
        assert_eq!(data(b"data:  x\n\n"), [" x"]);
        assert_eq!(data(b"data:x\n\n"), ["x"]);
    }

    #[test]
    fn bloco_sem_data_nao_vira_evento_nem_zera_o_seguinte() {
        let out = events(b"event: so-evento\n\ndata: ok\n\n");
        assert_eq!(out, [("message".into(), "ok".into(), None, false)]);
    }

    #[test]
    fn data_vazio_ainda_vira_evento() {
        assert_eq!(data(b"data:\n\n"), [""]);
    }

    #[test]
    fn fim_sem_linha_em_branco_nao_vira_evento() {
        assert!(data(b"data: incompleto\n").is_empty());
    }

    #[test]
    fn crlf_lf_e_cr_sozinho_terminam_linha() {
        assert_eq!(data(b"data: a\r\n\r\n"), ["a"]);
        assert_eq!(data(b"data: b\n\n"), ["b"]);
        assert_eq!(data(b"data: c\r\rdata: d\r\r"), ["c", "d"]);
    }

    #[test]
    fn cr_no_fim_do_pedaco_nao_espera_o_proximo() {
        let mut parser = SseParser::new();
        // O primeiro pedaço termina em `\r`: a linha já fecha, e o bloco fecha com o próximo `\r`.
        let first = parser.push(b"data: x\r");
        assert!(first.is_empty());
        let second = parser.push(b"\r");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].data, "x");
    }

    #[test]
    fn lf_depois_de_cr_em_outro_pedaco_nao_vira_linha_vazia() {
        let mut parser = SseParser::new();
        assert!(parser.push(b"data: x\r").is_empty());
        // Este `\n` completa o `\r\n` anterior; não pode fechar o bloco sozinho.
        assert!(parser.push(b"\ndata: y\n").is_empty());
        let out = parser.push(b"\n");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, "x\ny");
    }

    #[test]
    fn bom_no_inicio_e_removido_mesmo_dividido_em_pedacos() {
        let mut parser = SseParser::new();
        assert!(parser.push(&BOM[..2]).is_empty());
        assert!(parser.push(&BOM[2..]).is_empty());
        let out = parser.push(b"data: ok\n\n");
        assert_eq!(out[0].data, "ok");
        // Um BOM no meio do fluxo não é removido: só o do começo conta.
        let out = events("data: \u{feff}x\n\n".as_bytes());
        assert_eq!(out[0].1, "\u{feff}x");
    }

    #[test]
    fn utf8_partido_entre_pedacos_fica_intacto() {
        let text = "data: ação\n\n".as_bytes();
        // Corta no meio do `ç` (dois bytes).
        let cut = text.iter().position(|&b| b == 0xC3).unwrap() + 1;
        let mut parser = SseParser::new();
        assert!(parser.push(&text[..cut]).is_empty());
        let out = parser.push(&text[cut..]);
        assert_eq!(out[0].data, "ação");
    }

    #[test]
    fn linha_partida_em_qualquer_byte_da_o_mesmo_resultado() {
        let text = "event: msg\nid: 3\ndata: linha um\ndata: é dois\n\n";
        let whole = events(text.as_bytes());
        for cut in 0..text.len() {
            let mut parser = SseParser::new();
            let mut out = parser.push(&text.as_bytes()[..cut]);
            out.extend(parser.push(&text.as_bytes()[cut..]));
            let got: Vec<_> = out
                .into_iter()
                .map(|e| (e.event, e.data, e.id, e.truncated))
                .collect();
            assert_eq!(got, whole, "corte em {cut}");
        }
    }

    #[test]
    fn linha_longa_e_cortada_e_marcada_sem_crescer() {
        let mut input = b"data: ".to_vec();
        input.extend(std::iter::repeat_n(b'a', MAX_LINE_BYTES * 3));
        input.extend_from_slice(b"\n\n");
        let mut parser = SseParser::new();
        let out = parser.push(&input);
        assert_eq!(out.len(), 1);
        assert!(out[0].truncated);
        assert!(out[0].data.len() <= MAX_LINE_BYTES);
    }

    #[test]
    fn evento_sem_fim_e_cortado_no_limite_do_evento() {
        let mut input = Vec::new();
        for _ in 0..(MAX_EVENT_BYTES / 1000 + 50) {
            input.extend_from_slice(b"data: ");
            input.extend(std::iter::repeat_n(b'z', 1000));
            input.push(b'\n');
        }
        input.extend_from_slice(b"\n");
        let out = SseParser::new().push(&input);
        assert_eq!(out.len(), 1);
        assert!(out[0].truncated);
        assert!(out[0].data.len() <= MAX_EVENT_BYTES + 1);
    }

    #[test]
    fn corte_de_dados_nao_quebra_caractere() {
        // O limite do evento cai no meio de um `é` (dois bytes): o caractere inteiro sai.
        let mut parser = SseParser::new();
        parser.data = "a".repeat(MAX_EVENT_BYTES - 1);
        parser.push_data("é");
        assert!(parser.truncated);
        assert_eq!(parser.data.len(), MAX_EVENT_BYTES);
        assert!(parser.data.ends_with('\n'));
        assert!(
            parser.data[..parser.data.len() - 1]
                .chars()
                .all(|c| c == 'a')
        );
    }

    #[test]
    fn evento_cortado_marca_so_o_evento_seguinte_fica_limpo() {
        let mut input = b"data: ".to_vec();
        input.extend(std::iter::repeat_n(b'x', MAX_LINE_BYTES * 2));
        input.extend_from_slice(b"\n\ndata: depois\n\n");
        let out = SseParser::new().push(&input);
        assert_eq!(out.len(), 2);
        assert!(out[0].truncated);
        assert!(!out[1].truncated);
        assert_eq!(out[1].data, "depois");
    }

    #[test]
    fn texto_bruto_do_evento_e_o_que_chegou_com_comentario_e_linha_em_branco() {
        let out = SseParser::new().push(b": oi\r\nevent: a\r\ndata: x\r\n\r\n");
        assert_eq!(out[0].raw, ": oi\nevent: a\ndata: x\n\n");
    }

    #[test]
    fn bloco_so_com_comentario_nao_vaza_para_o_evento_seguinte() {
        let out = SseParser::new().push(b": keep-alive\n\ndata: y\n\n");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].raw, "data: y\n\n");
    }

    #[test]
    fn finish_devolve_o_bloco_sem_fim_e_a_linha_pendente() {
        let mut parser = SseParser::new();
        // O primeiro bloco fecha com linha em branco e vira evento; o segundo não fecha.
        let out = parser.push(b"data: a\n\ndata: b\nparcial");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, "a");
        assert_eq!(parser.finish(), "data: b\nparcial");
        // Depois do finish, o leitor começa do zero.
        assert_eq!(parser.finish(), "");
    }

    #[test]
    fn json_de_uma_linha_so_com_100_kib_nao_e_cortado() {
        let json = format!("{{\"k\":\"{}\"}}", "x".repeat(100 * 1024));
        let input = format!("data: {json}\n\n");
        let out = SseParser::new().push(input.as_bytes());
        assert_eq!(out.len(), 1);
        assert!(!out[0].truncated);
        assert_eq!(out[0].data, json);
    }

    #[test]
    fn comentarios_sem_fim_nao_crescem_alem_do_limite() {
        let mut input = Vec::new();
        for _ in 0..(MAX_EVENT_BYTES / 10 + 100) {
            input.extend_from_slice(b": keep-alive\n");
        }
        let mut parser = SseParser::new();
        assert!(parser.push(&input).is_empty());
        assert!(parser.raw.len() <= MAX_EVENT_BYTES);
        assert!(parser.truncated);
    }
}
