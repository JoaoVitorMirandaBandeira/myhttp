//! Resposta `text/event-stream`: a lista de eventos que chegam, o evento aberto e o redesenho.
//!
//! Os eventos vêm do transporte pelo callback e ficam em `EventLog`. A tela guarda a lista como
//! uma foto: ela só é trocada enquanto a rolagem está no fim, ou ao terminar o stream. Quando a
//! pessoa sobe a lista, a foto fica parada e a tela conta os eventos novos. Os números (recebidos,
//! guardados, descartados) seguem o registro a cada revisão, mesmo com a lista parada.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use gpui_kit::{prelude::*, *};
use myhttp_transport::SseEvent;

use crate::{
    Icon, IconName, Workbench, action,
    body::size_label,
    event_log::{EventLog, SHOWN_EVENTS, StreamEvent, detail},
    response::ResponseState,
    response_view::{text_button, warning},
    theme::*,
};

/// Intervalo mínimo entre dois redesenhos enquanto o stream chega.
pub const REDRAW_EVERY: Duration = Duration::from_millis(150);

/// Distância do fim, em pixels, que ainda conta como "no fim" da lista. Cobre o padding do último item.
const AT_END_SLACK: f32 = 24.;

/// Caracteres do tipo e do id numa linha da lista, no título do evento aberto e no aviso.
const LABEL_CHARS: usize = 40;

/// O evento aberto. Guarda o evento inteiro, para continuar mostrado mesmo depois de descartado.
pub struct OpenEvent {
    pub event: Arc<StreamEvent>,
    /// Os dados, formatados se forem JSON válido, cortados em `DETAIL_BYTES`.
    pub text: String,
    pub json: bool,
    pub clipped: bool,
}

impl OpenEvent {
    fn new(event: Arc<StreamEvent>) -> Self {
        let (text, json, clipped) = detail(&event.data);
        Self {
            event,
            text,
            json,
            clipped,
        }
    }
}

/// Números do registro. Atualizados a cada revisão nova, com a lista parada ou não.
#[derive(Default)]
struct Counts {
    received: u64,
    retained: usize,
    dropped: u64,
    dropped_bytes: u64,
    truncated: u64,
    /// Há um bloco final que não chegou ao fim (sem linha em branco).
    rest: bool,
}

impl Counts {
    fn of(log: &EventLog) -> Self {
        Self {
            received: log.received(),
            retained: log.retained_count(),
            dropped: log.dropped(),
            dropped_bytes: log.dropped_bytes(),
            truncated: log.truncated_received(),
            rest: !log.rest().is_empty(),
        }
    }
}

/// Medidas da lista neste instante, em pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measure {
    /// Quanto a lista pode rolar no total.
    pub max: f32,
    /// Quanto já foi rolado (positivo para baixo).
    pub scrolled: f32,
    /// Altura da área da lista.
    pub height: f32,
}

/// O que a tela faz depois de uma medida.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tick {
    /// Há o que redesenhar.
    pub redraw: bool,
    /// A lista deve descer até o último evento.
    pub to_end: bool,
}

/// O que a tela guarda de um stream: a lista, a rolagem e o evento aberto.
pub struct StreamBody {
    pub log: Arc<Mutex<EventLog>>,
    /// Por que o stream acabou sem o fim normal (cancelamento ou queda). `None` no fim normal.
    pub ended: Option<String>,
    /// A rolagem está no fim: a lista acompanha os eventos novos. Sai do fim quando a pessoa sobe.
    pub follow: bool,
    pub open: Option<OpenEvent>,
    pub scroll: ScrollHandle,
    /// Eventos da lista, como estavam quando a lista foi trocada pela última vez.
    list: Vec<Arc<StreamEvent>>,
    /// Eventos recebidos quando a lista foi trocada: a diferença para o registro são os pendentes.
    list_received: u64,
    /// Revisão do registro quando a lista foi trocada.
    list_revision: u64,
    counts: Counts,
    /// Revisão do registro na última medida.
    seen_revision: u64,
    /// Altura da área da lista na última medida. Mudar a altura não é rolagem da pessoa.
    viewport: f32,
}

impl StreamBody {
    pub fn new(log: Arc<Mutex<EventLog>>) -> Self {
        Self {
            log,
            ended: None,
            follow: true,
            open: None,
            scroll: ScrollHandle::new(),
            list: Vec::new(),
            list_received: 0,
            list_revision: 0,
            counts: Counts::default(),
            seen_revision: 0,
            viewport: 0.,
        }
    }

    /// Devolve o estado da tela e deixa um vazio no lugar; o registro continua o mesmo.
    pub fn take(&mut self) -> Self {
        std::mem::replace(self, Self::new(Arc::clone(&self.log)))
    }

    /// Eventos que chegaram depois da foto e ainda não aparecem na lista.
    fn pending(&self) -> u64 {
        self.counts.received.saturating_sub(self.list_received)
    }

    /// O evento `seq` para abrir: da lista na tela, ou do registro. Com a lista parada, um evento
    /// visível pode já ter saído do registro, e então só a foto o tem.
    fn event_at(&self, seq: u64) -> Option<Arc<StreamEvent>> {
        let from_list = self.list.iter().find(|event| event.seq == seq);
        from_list
            .cloned()
            .or_else(|| self.log.lock().ok().and_then(|log| log.find(seq)))
    }

    /// Recebe uma medida da lista e diz o que fazer. A foto só muda com a rolagem no fim (ou se a
    /// área mudou de altura com a rolagem no fim); os números mudam a cada revisão nova.
    pub fn tick(&mut self, measure: Measure) -> Tick {
        let shared = Arc::clone(&self.log);
        let Ok(log) = shared.lock() else {
            return Tick::default();
        };
        let revision = log.revision();
        // Abrir um evento ou surgir um aviso encolhe a área: a rolagem muda sem a pessoa mexer.
        let resized = self.follow && measure.height != self.viewport;
        self.viewport = measure.height;
        if !resized {
            self.follow = measure.scrolled >= measure.max - AT_END_SLACK;
        }
        let changed = revision != self.seen_revision;
        self.seen_revision = revision;
        if changed {
            self.counts = Counts::of(&log);
        }
        if self.follow && (revision != self.list_revision || resized) {
            self.reread(&log);
            return Tick {
                redraw: true,
                to_end: true,
            };
        }
        Tick {
            redraw: changed,
            to_end: false,
        }
    }

    /// Volta ao fim: a lista passa a mostrar o que estava de fora. Quem chama desce a lista.
    pub fn resume(&mut self) {
        self.follow = true;
        let shared = Arc::clone(&self.log);
        if let Ok(log) = shared.lock() {
            self.reread(&log);
        }
    }

    /// Pede à lista que desça até o último evento.
    pub fn to_end(&self) {
        if let Some(last) = self.list.len().checked_sub(1) {
            self.scroll.scroll_to_item(last);
        }
    }

    /// Último passo, com o registro fechado: a lista e os números passam a ser os do registro.
    /// Devolve `true` se a lista deve descer até o fim.
    pub fn settle(&mut self) -> bool {
        let shared = Arc::clone(&self.log);
        if let Ok(log) = shared.lock() {
            self.reread(&log);
        }
        self.follow
    }

    /// Passa a lista e os números para o que está no registro agora.
    fn reread(&mut self, log: &EventLog) {
        self.list = log.recent(SHOWN_EVENTS);
        self.list_received = log.received();
        self.list_revision = log.revision();
        self.counts = Counts::of(log);
    }
}

/// O envio de um stream enquanto ele chega. O registro é compartilhado com o callback do transporte.
pub struct LiveStream {
    pub log: Arc<Mutex<EventLog>>,
    /// Liga quando os cabeçalhos chegam: só então a tela mostra a lista.
    pub streaming: Arc<AtomicBool>,
    pub body: StreamBody,
    /// Quem redesenha só roda enquanto este `Arc` existir.
    pub alive: Arc<()>,
}

impl LiveStream {
    pub fn new() -> Self {
        let log = Arc::new(Mutex::new(EventLog::default()));
        Self {
            body: StreamBody::new(Arc::clone(&log)),
            log,
            streaming: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(()),
        }
    }

    pub fn is_streaming(&self) -> bool {
        self.streaming.load(Ordering::Acquire)
    }
}

impl Default for LiveStream {
    fn default() -> Self {
        Self::new()
    }
}

/// Callback do transporte: cada evento entra no registro com a hora em que chegou.
pub fn recorder(log: Arc<Mutex<EventLog>>) -> impl FnMut(SseEvent) + Send + 'static {
    move |event| {
        if let Ok(mut log) = log.lock() {
            log.push(event, SystemTime::now());
        }
    }
}

/// Texto recebido, para copiar e salvar: os eventos guardados e o bloco que não chegou ao fim.
pub fn received_text(log: &Mutex<EventLog>) -> String {
    log.lock()
        .map(|log| log.received_text())
        .unwrap_or_default()
}

/// Hora do evento com milissegundos, no fuso local.
fn clock(at: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(at)
        .format("%H:%M:%S%.3f")
        .to_string()
}

/// Corta um rótulo longo (tipo ou id) para a linha da lista.
fn short(text: &str) -> String {
    if text.chars().count() > LABEL_CHARS {
        let mut cut: String = text.chars().take(LABEL_CHARS).collect();
        cut.push('…');
        cut
    } else {
        text.to_owned()
    }
}

impl Workbench {
    /// O estado de stream da requisição, se a resposta atual tem um.
    pub(crate) fn stream_body_mut(&mut self, id: usize) -> Option<&mut StreamBody> {
        match &mut self.drafts[id].response {
            ResponseState::Sending(pending) => Some(&mut pending.live.body),
            ResponseState::Complete(_, inspection) => inspection.stream.as_mut(),
            _ => None,
        }
    }

    /// Chamado a cada `REDRAW_EVERY`: mede a lista, acompanha o fim e redesenha se preciso.
    pub(crate) fn stream_tick(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(body) = self.stream_body_mut(id) else {
            return;
        };
        let measure = Measure {
            max: f32::from(body.scroll.max_offset().y),
            scrolled: -f32::from(body.scroll.offset().y),
            height: f32::from(body.scroll.bounds().size.height),
        };
        let tick = body.tick(measure);
        if tick.to_end {
            body.to_end();
        }
        if tick.redraw {
            cx.notify();
        }
    }

    /// Volta ao fim da lista e passa a mostrar os eventos que estavam de fora.
    pub(crate) fn stream_resume(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(body) = self.stream_body_mut(id) {
            body.resume();
            body.to_end();
            cx.notify();
        }
    }

    /// Abre o evento `seq`, ou fecha se ele já está aberto.
    pub(crate) fn toggle_stream_event(&mut self, id: usize, seq: u64, cx: &mut Context<Self>) {
        let Some(body) = self.stream_body_mut(id) else {
            return;
        };
        if body.open.as_ref().is_some_and(|open| open.event.seq == seq) {
            body.open = None;
        } else if let Some(event) = body.event_at(seq) {
            body.open = Some(OpenEvent::new(event));
        }
        cx.notify();
    }

    /// Fecha o evento aberto.
    pub(crate) fn close_stream_event(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(body) = self.stream_body_mut(id) {
            body.open = None;
            cx.notify();
        }
    }

    /// O painel de um stream. `streaming` diz se ainda chega evento; `controls` mostra Copiar e
    /// Salvar, que só fazem sentido depois do fim; `notice` é o aviso do último salvamento.
    pub(crate) fn stream_panel(
        &self,
        body: &StreamBody,
        id: usize,
        controls: bool,
        streaming: bool,
        notice: Option<Stateful<Div>>,
        cx: &Context<Self>,
    ) -> Div {
        let counts = &body.counts;
        let title = if streaming {
            "Recebendo"
        } else if body.ended.is_some() {
            "Interrompido"
        } else {
            "Stream encerrado"
        };
        let mut panel = div().flex().flex_col().flex_1().min_h_0().min_w_0().child(
            div()
                .id("stream-status")
                .role(Role::Status)
                .aria_label(format!(
                    "{title}. {} evento(s) recebido(s)",
                    counts.received
                ))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .px_5()
                .py_2()
                .text_size(px(12.))
                .text_color(rgb(TEXT_MUTED))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if streaming { ACCENT_TEXT } else { TEXT }))
                        .child(title),
                )
                .child(format!("{} evento(s) recebido(s)", counts.received))
                .child(format!("{} guardado(s)", counts.retained)),
        );
        if controls {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_2()
                    .px_5()
                    .child(div().flex_1())
                    .child(
                        action("copy-body")
                            .size(px(28.))
                            .accessibility_label("Copiar corpo")
                            .child(Icon::new(IconName::Copy).size(px(14.)))
                            .on_click({
                                let log = Arc::clone(&body.log);
                                move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(received_text(
                                        &log,
                                    )))
                                }
                            }),
                    )
                    .child(
                        text_button("save-body", "Salvar corpo…")
                            .accessibility_label("Salvar corpo")
                            .on_click(cx.listener(|this, _, _, cx| this.save_response(cx))),
                    ),
            );
        }
        if let Some(notice) = notice {
            panel = panel.child(notice);
        }
        if let Some(message) = &body.ended {
            panel = panel.child(warning(format!(
                "Stream interrompido: {message} O que chegou continua na tela."
            )));
        }
        let pending = body.pending();
        if streaming && !body.follow && pending > 0 {
            panel = panel.child(
                div()
                    .id("stream-pending")
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_5()
                    .py_1()
                    .text_size(px(12.))
                    .text_color(rgb(TEXT_MUTED))
                    .child(format!("{pending} evento(s) novo(s) abaixo"))
                    .child(
                        text_button("stream-resume", "Ir para o fim")
                            .accessibility_label("Ir para o fim da lista")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.stream_resume(id, cx)),
                            ),
                    ),
            );
        }
        if counts.dropped > 0 {
            panel = panel.child(warning(format!(
                "{} evento(s) antigo(s) saíram da memória ({}). Copiar e Salvar usam só o que ficou guardado.",
                counts.dropped,
                size_label(counts.dropped_bytes)
            )));
        }
        if counts.truncated > 0 {
            panel = panel.child(warning(format!(
                "{} evento(s) chegaram cortados no limite de 256 KiB por evento. Copiar e Salvar trazem o texto cortado.",
                counts.truncated
            )));
        }
        if counts.rest {
            panel = panel.child(warning(
                "O último bloco não terminou com linha em branco: não virou evento, mas entra no texto de Copiar e Salvar.",
            ));
        }
        // Só vale com a lista em dia: com ela parada, a lista não é "os últimos" do registro.
        if counts.retained > body.list.len() && pending == 0 {
            panel = panel.child(warning(format!(
                "Mostrando os últimos {} de {} eventos guardados.",
                body.list.len(),
                counts.retained
            )));
        }
        if let Some(open) = &body.open {
            let event = &open.event;
            let mut meta = format!(
                "Evento #{} · {} · {}",
                event.seq,
                short(&event.event),
                clock(event.at)
            );
            if let Some(id) = &event.id {
                meta.push_str(&format!(" · id {}", short(id)));
            }
            let mut notes = vec![if open.json { "JSON formatado" } else { "Texto" }];
            if open.clipped {
                notes.push("cortado em 16 KiB");
            }
            if event.truncated {
                notes.push("evento cortado ao chegar");
            }
            panel = panel.child(
                div()
                    .id("stream-open")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_5()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(BORDER_RESPONSE))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .text_color(rgb(TEXT_MUTED))
                                    .child(meta),
                            )
                            .child(
                                text_button("stream-close", "Fechar")
                                    .accessibility_label("Fechar evento")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.close_stream_event(id, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("stream-open-data")
                            .max_h(px(180.))
                            .overflow_y_scroll()
                            .font_family(MONO)
                            .text_size(px(CODE_SIZE))
                            .text_color(rgb(TEXT_SECONDARY))
                            .child(open.text.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(TEXT_SUBTLE))
                            .child(notes.join(" · ")),
                    ),
            );
        }
        let list = div()
            .id("received-events")
            .role(Role::List)
            .aria_label("Eventos recebidos")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&body.scroll)
            .px_5()
            .py_2()
            .font_family(MONO)
            .text_size(px(CODE_SIZE))
            .children(body.list.iter().enumerate().map(|(index, event)| {
                let seq = event.seq;
                let label = short(&event.event);
                let open_here = body.open.as_ref().is_some_and(|open| open.event.seq == seq);
                div()
                    .id(("stream-event", index))
                    .role(Role::ListItem)
                    .aria_label(format!("Evento {seq}: {label}"))
                    .flex()
                    .gap_3()
                    .py(px(5.))
                    .border_b_1()
                    .border_color(rgb(BORDER_RESPONSE))
                    .when(open_here, |row| row.bg(rgb(BG_SEGMENT_ON)))
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(TEXT_SUBTLE))
                            .child(clock(event.at)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(TEXT_MUTED))
                            .child(format!("#{seq}")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(180.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(rgb(ACCENT_TEXT))
                            .child(label),
                    )
                    .when_some(event.id.as_deref().map(short), |row, id| {
                        row.child(
                            div()
                                .flex_none()
                                .max_w(px(180.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(rgb(TEXT_SUBTLE))
                                .child(format!("id {id}")),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(TEXT_SECONDARY))
                            .child(event.preview.clone()),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_stream_event(id, seq, cx)),
                    )
            }));
        panel.child(list)
    }
}

#[cfg(test)]
mod tests {
    // Imports explícitos: o glob de `super` traz o prelude do gpui, que tem um `test` próprio.
    use super::{Measure, StreamBody};
    use crate::event_log::{EventLog, MAX_EVENTS};
    use myhttp_transport::SseParser;
    use std::{
        sync::{Arc, Mutex},
        time::SystemTime,
    };

    fn body() -> (Arc<Mutex<EventLog>>, StreamBody) {
        let log = Arc::new(Mutex::new(EventLog::default()));
        let body = StreamBody::new(Arc::clone(&log));
        (log, body)
    }

    fn push(log: &Mutex<EventLog>, data: &str) {
        let events = SseParser::new().push(format!("data: {data}\n\n").as_bytes());
        for event in events {
            log.lock().expect("registro").push(event, SystemTime::now());
        }
    }

    fn at(max: f32, scrolled: f32) -> Measure {
        Measure {
            max,
            scrolled,
            height: 300.,
        }
    }

    #[test]
    fn voltar_ao_fim_com_stream_quieto_mostra_os_pendentes() {
        let (log, mut body) = body();
        body.tick(at(0., 0.));
        for index in 0..3 {
            push(&log, &index.to_string());
        }
        body.tick(at(100., 0.));
        assert!(!body.follow);
        assert_eq!(body.pending(), 3);
        // A pessoa rola até o fim, e nada mais chega.
        let tick = body.tick(at(100., 100.));
        assert!(body.follow);
        assert!(tick.to_end);
        assert_eq!(body.pending(), 0);
        assert_eq!(body.list.len(), 3);
    }

    #[test]
    fn descarte_com_a_lista_parada_atualiza_o_aviso() {
        let (log, mut body) = body();
        body.tick(at(0., 0.));
        push(&log, "primeiro");
        body.tick(at(100., 0.));
        let shown = body.list.len();
        for index in 0..MAX_EVENTS {
            push(&log, &index.to_string());
        }
        let tick = body.tick(at(100., 0.));
        assert!(!body.follow);
        assert!(tick.redraw);
        assert!(!tick.to_end);
        assert_eq!(body.counts.dropped, 1);
        assert_eq!(body.list.len(), shown);
    }

    #[test]
    fn evento_da_lista_parada_abre_mesmo_depois_de_sair_do_registro() {
        let (log, mut body) = body();
        body.tick(at(0., 0.));
        push(&log, "visivel");
        // A lista mostra o evento 1 e para de acompanhar.
        body.tick(at(0., 0.));
        body.tick(at(100., 0.));
        assert!(!body.follow);
        for index in 0..MAX_EVENTS {
            push(&log, &index.to_string());
        }
        // Com o registro cheio, o evento 1 já saiu dele, mas a foto ainda o tem.
        assert!(log.lock().expect("registro").find(1).is_none());
        let event = body.event_at(1).expect("evento visível na lista");
        assert_eq!(event.data, "visivel");
    }

    #[test]
    fn mudar_a_altura_da_area_nao_tira_o_acompanhamento() {
        let (log, mut body) = body();
        body.tick(at(0., 0.));
        push(&log, "a");
        body.tick(at(0., 0.));
        assert!(body.follow);
        // Abrir um evento encolhe a área: o máximo cresce, e a pessoa não rolou.
        let tick = body.tick(Measure {
            max: 200.,
            scrolled: 0.,
            height: 200.,
        });
        assert!(body.follow);
        assert!(tick.to_end);
    }
}
