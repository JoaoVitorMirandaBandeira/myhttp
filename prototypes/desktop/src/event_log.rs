//! Eventos de um stream `text/event-stream` guardados para a janela.
//!
//! Guarda só os mais recentes, até um limite de quantidade e de bytes, e conta o que saiu. O texto
//! guardado é o que chegou (`raw` de cada evento, mais o resto sem fim de evento), não uma
//! reconstrução. A lista da tela desenha só os últimos `SHOWN_EVENTS`.

use std::{collections::VecDeque, sync::Arc, time::SystemTime};

use myhttp_transport::{MAX_EVENT_BYTES, SseEvent};

use crate::response_model::formatted_view;

/// Eventos guardados ao mesmo tempo.
pub const MAX_EVENTS: usize = 1_000;
/// Bytes guardados ao mesmo tempo (texto recebido de cada evento).
pub const MAX_BYTES: usize = 1024 * 1024;
/// Eventos desenhados de uma vez na lista; os mais antigos guardados ficam só no texto.
pub const SHOWN_EVENTS: usize = 200;
/// Dados mostrados numa linha da lista.
const PREVIEW_CHARS: usize = 160;
/// Dados mostrados ao abrir um evento. Acima disso, o texto é cortado.
pub const DETAIL_BYTES: usize = 16 * 1024;

/// Um evento guardado. Fica em `Arc` para que o evento aberto sobreviva ao descarte.
pub struct StreamEvent {
    /// Número do evento no stream, a partir de 1. Não se repete, mesmo depois de descartado.
    pub seq: u64,
    /// Hora em que o evento chegou.
    pub at: SystemTime,
    pub event: String,
    pub id: Option<String>,
    pub data: String,
    /// O texto recebido do bloco, como chegou.
    pub raw: String,
    pub truncated: bool,
    /// Primeira linha dos dados, cortada, para a lista.
    pub preview: String,
}

impl StreamEvent {
    fn new(seq: u64, event: SseEvent, at: SystemTime) -> Self {
        let preview = preview(&event.data);
        Self {
            seq,
            at,
            event: event.event,
            id: event.id,
            data: event.data,
            raw: event.raw,
            truncated: event.truncated,
            preview,
        }
    }
}

/// Bytes que um evento ocupa: o texto bruto, os dados, o tipo e o id. O id persiste de um bloco
/// para o seguinte, então um id grande conta em cada evento que o repete.
fn cost(event: &StreamEvent) -> usize {
    event.raw.len()
        + event.data.len()
        + event.event.len()
        + event.id.as_ref().map_or(0, String::len)
}

fn preview(data: &str) -> String {
    let line = data.lines().next().unwrap_or("");
    if line.chars().count() > PREVIEW_CHARS {
        let mut cut: String = line.chars().take(PREVIEW_CHARS).collect();
        cut.push('…');
        cut
    } else {
        line.to_owned()
    }
}

/// Os eventos recebidos até agora, com os mais recentes guardados.
#[derive(Default)]
pub struct EventLog {
    events: VecDeque<Arc<StreamEvent>>,
    /// Soma de `cost` dos eventos guardados.
    retained_bytes: usize,
    received: u64,
    truncated_received: u64,
    dropped: u64,
    dropped_bytes: u64,
    /// Texto recebido que não formou evento, guardado no fim do stream.
    rest: String,
    /// Sobe a cada mudança; quem desenha compara para saber se há novidade.
    revision: u64,
}

impl EventLog {
    pub fn push(&mut self, event: SseEvent, at: SystemTime) {
        self.received += 1;
        if event.truncated {
            self.truncated_received += 1;
        }
        let event = StreamEvent::new(self.received, event, at);
        let bytes = cost(&event);
        while !self.events.is_empty()
            && (self.events.len() >= MAX_EVENTS || self.retained_bytes + bytes > MAX_BYTES)
        {
            if let Some(old) = self.events.pop_front() {
                let old_bytes = cost(&old);
                self.retained_bytes -= old_bytes;
                self.dropped += 1;
                self.dropped_bytes += old_bytes as u64;
            }
        }
        self.retained_bytes += bytes;
        self.events.push_back(Arc::new(event));
        self.revision += 1;
    }

    /// Guarda o texto que não formou evento. Limitado ao tamanho de um evento.
    pub fn set_rest(&mut self, rest: String) {
        let end = rest.floor_char_boundary(MAX_EVENT_BYTES);
        self.rest = rest[..end].to_owned();
        self.revision += 1;
    }

    /// Texto que não formou evento; vazio quando o corpo terminou limpo.
    pub fn rest(&self) -> &str {
        &self.rest
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Quantos eventos estão guardados agora.
    pub fn retained_count(&self) -> usize {
        self.events.len()
    }

    /// Eventos recebidos no total, guardados ou não.
    pub fn received(&self) -> u64 {
        self.received
    }

    /// Eventos recebidos que chegaram cortados pelos limites do leitor.
    pub fn truncated_received(&self) -> u64 {
        self.truncated_received
    }

    /// Eventos que saíram da memória.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn dropped_bytes(&self) -> u64 {
        self.dropped_bytes
    }

    /// Os últimos `limit` eventos guardados, do mais antigo para o mais novo.
    pub fn recent(&self, limit: usize) -> Vec<Arc<StreamEvent>> {
        let skip = self.events.len().saturating_sub(limit);
        self.events.iter().skip(skip).cloned().collect()
    }

    /// O evento de número `seq`, se ainda estiver guardado.
    pub fn find(&self, seq: u64) -> Option<Arc<StreamEvent>> {
        self.events
            .binary_search_by_key(&seq, |event| event.seq)
            .ok()
            .map(|index| Arc::clone(&self.events[index]))
    }

    /// O texto recebido guardado: o bruto de cada evento, em ordem, e depois o resto. Não tem os
    /// eventos descartados: quem usa avisa quando `dropped` é maior que zero.
    pub fn received_text(&self) -> String {
        let mut text = String::new();
        for event in &self.events {
            text.push_str(&event.raw);
        }
        text.push_str(&self.rest);
        text
    }
}

/// O que a janela mostra ao abrir um evento: os dados, formatados se forem JSON válido e cortados
/// em `DETAIL_BYTES`. Devolve também se é JSON e se foi cortado.
pub fn detail(data: &str) -> (String, bool, bool) {
    // Mesma regra da aba de resposta: é JSON se `serde_json` lê o texto. Vazio e `{{variável}}`
    // não são; o formatador de modelos de requisição aceita os dois, por isso não é usado aqui.
    let json = serde_json::from_str::<serde_json::Value>(data).is_ok();
    let (text, lines_clipped) = if json {
        formatted_view(data)
    } else {
        (data.to_owned(), false)
    };
    if text.len() <= DETAIL_BYTES {
        return (text, json, lines_clipped);
    }
    let end = text.floor_char_boundary(DETAIL_BYTES);
    (text[..end].to_owned(), json, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn event(data: &str) -> SseEvent {
        SseEvent {
            event: "message".into(),
            id: None,
            data: data.into(),
            raw: format!("data: {data}\n\n"),
            truncated: false,
        }
    }

    fn at() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1)
    }

    #[test]
    fn limite_de_quantidade_descarta_os_mais_antigos_e_conta() {
        let mut log = EventLog::default();
        for index in 0..(MAX_EVENTS + 5) {
            log.push(event(&index.to_string()), at());
        }
        assert_eq!(log.retained_count(), MAX_EVENTS);
        assert_eq!(log.dropped(), 5);
        assert_eq!(log.received(), (MAX_EVENTS + 5) as u64);
        // O primeiro guardado tem o número 6: os cinco primeiros saíram.
        assert_eq!(log.recent(MAX_EVENTS)[0].seq, 6);
        assert!(log.find(5).is_none());
        assert_eq!(log.find(6).unwrap().data, "5");
    }

    #[test]
    fn limite_de_bytes_descarta_antes_de_passar_do_teto() {
        let mut log = EventLog::default();
        let big = "x".repeat(300 * 1024);
        for _ in 0..10 {
            log.push(event(&big), at());
        }
        assert!(log.retained_count() < 10);
        assert!(log.retained_count() * 300 * 1024 <= MAX_BYTES);
        assert_eq!(log.dropped() as usize + log.retained_count(), 10);
        assert!(log.dropped_bytes() > 0);
    }

    #[test]
    fn id_persistente_conta_em_cada_evento_guardado() {
        // O id de 250 KiB não vem de novo nos blocos seguintes, mas cada evento guarda uma cópia.
        let mut log = EventLog::default();
        let id = "i".repeat(250 * 1024);
        log.push(
            SseEvent {
                event: "message".into(),
                id: Some(id.clone()),
                data: "a".into(),
                raw: format!("id: {id}\ndata: a\n\n"),
                truncated: false,
            },
            at(),
        );
        for index in 0..1_000 {
            log.push(
                SseEvent {
                    event: "message".into(),
                    id: Some(id.clone()),
                    data: index.to_string(),
                    raw: format!("data: {index}\n\n"),
                    truncated: false,
                },
                at(),
            );
        }
        assert!(log.retained_count() <= 4);
        assert!(log.retained_bytes <= MAX_BYTES);
        assert!(log.dropped() > 0);
    }

    #[test]
    fn revisao_sobe_a_cada_evento() {
        let mut log = EventLog::default();
        assert_eq!(log.revision(), 0);
        log.push(event("a"), at());
        log.push(event("b"), at());
        assert_eq!(log.revision(), 2);
    }

    #[test]
    fn recent_devolve_o_fim_na_ordem() {
        let mut log = EventLog::default();
        for index in 0..5 {
            log.push(event(&index.to_string()), at());
        }
        let data: Vec<String> = log.recent(2).iter().map(|e| e.data.clone()).collect();
        assert_eq!(data, ["3", "4"]);
    }

    #[test]
    fn previa_e_a_primeira_linha_cortada() {
        assert_eq!(preview("primeira\nsegunda"), "primeira");
        let long = "á".repeat(PREVIEW_CHARS + 3);
        let cut = preview(&long);
        assert_eq!(cut.chars().count(), PREVIEW_CHARS + 1);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn texto_recebido_e_o_bruto_de_cada_evento_mais_o_resto() {
        let mut log = EventLog::default();
        log.push(
            SseEvent {
                event: "ping".into(),
                id: Some("7".into()),
                data: "linha um\nlinha dois".into(),
                raw: ": oi\nevent: ping\nid: 7\ndata: linha um\ndata: linha dois\n\n".into(),
                truncated: false,
            },
            at(),
        );
        log.push(event("sozinho"), at());
        log.set_rest("data: pendente".into());
        assert_eq!(
            log.received_text(),
            ": oi\nevent: ping\nid: 7\ndata: linha um\ndata: linha dois\n\ndata: sozinho\n\ndata: pendente"
        );
        assert_eq!(log.rest(), "data: pendente");
    }

    #[test]
    fn resto_e_limitado_ao_tamanho_de_um_evento() {
        let mut log = EventLog::default();
        log.set_rest("é".repeat(MAX_EVENT_BYTES));
        assert!(log.rest().len() <= MAX_EVENT_BYTES);
        assert!(log.rest().chars().all(|c| c == 'é'));
    }

    #[test]
    fn detalhe_so_rotula_json_de_verdade() {
        // Vazio e modelo de requisição não são JSON: ficam como texto, sem reformatar.
        let (text, json, clipped) = detail("");
        assert!(!json);
        assert!(!clipped);
        assert_eq!(text, "");

        let (text, json, _) = detail("{{x}}");
        assert!(!json);
        assert_eq!(text, "{{x}}");

        // JSON de verdade é formatado sem mexer nos números.
        let (text, json, _) = detail(r#"{"preco":1.50,"n":10}"#);
        assert!(json);
        assert!(text.contains("1.50"), "{text}");
        assert!(text.contains("\"n\": 10"), "{text}");
    }

    #[test]
    fn detalhe_formata_json_e_corta_texto_grande() {
        let (text, json, clipped) = detail(r#"{"a":1}"#);
        assert!(json);
        assert!(!clipped);
        assert!(text.contains('\n'));

        let (text, json, clipped) = detail(&"y".repeat(DETAIL_BYTES + 10));
        assert!(!json);
        assert!(clipped);
        assert_eq!(text.len(), DETAIL_BYTES);
    }
}
