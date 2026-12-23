use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use gpui_kit::component::{Sizable, window_paddings};
use gpui_kit::{component::spinner::Spinner, prelude::*, *};
use myhttp_history::Outcome;
use myhttp_script::ScriptResponse;
use myhttp_transport::{CancelHandle, HttpResponse, ResponseTiming, StreamEnd};

use crate::{
    Workbench,
    body::{BodyKind, size_label},
    demo::{Exchange, SendError},
    live_http,
    redaction::{Redactor, SentRequest},
    response_model,
    response_select::selectable,
    response_stream::{LiveStream, REDRAW_EVERY, recorder},
    response_view::Inspection,
    script_results::{failure_text, message_with_scripts, scripts_label, scripts_view},
    store::{
        Dispatch, Edit, EnvChange, Outgoing, Phase, Prepared, Screen, ScriptFailure, ScriptJob,
        ScriptPlan, ScriptReport, ScriptResult, ScriptRun, Snapshot, apply_script_request,
        is_blank_script, run_script, script_request, system_vault,
    },
    tab_button,
    theme::*,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ResponseTab {
    Body,
    Headers,
    Details,
    Scripts,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ResponseView {
    Pretty,
    Original,
    Tree,
}

pub enum ResponseState {
    Idle,
    Sending(Box<PendingSend>),
    Complete(Arc<Exchange>, Box<Inspection>),
    Error(SendError),
    Cancelled,
}

pub struct PendingSend {
    _task: Task<()>,
    /// Redesenha a tela enquanto o stream chega. Para quando o envio sai da tela.
    _redraw: Task<()>,
    cancel: CancelHandle,
    /// A resposta já chegou: daí em diante, cancelar só para o script de depois.
    answered: Arc<AtomicBool>,
    /// Os eventos do stream, quando a resposta é `text/event-stream`.
    pub(crate) live: LiveStream,
}

/// O que a tarefa devolve à tela: a resposta montada, e no caso de stream, como ele acabou
/// (`None` no fim normal; `Some` com o motivo, se caiu ou foi cancelado).
struct Done {
    exchange: Arc<Exchange>,
    prepared: response_model::Prepared,
    stream: Option<Option<String>>,
}

/// O que vem antes do envio: pronto, ou à espera do script de antes.
enum Before {
    Ready(Box<Sending>),
    Script {
        job: Box<ScriptJob>,
        edit: Box<Edit>,
    },
}

/// O envio montado: a requisição como saiu, o que sai e o histórico dela.
type Sending = Result<(Edit, Outgoing, Option<Snapshot>), SendError>;

impl Drop for PendingSend {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Workbench {
    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.current_request() else {
            return;
        };
        if matches!(self.drafts[id].response, ResponseState::Sending(_)) {
            return;
        }
        // Um verbo digitado e ainda não confirmado é o que se envia; se for inválido, nada
        // é enviado e o motivo fica na barra.
        self.confirm_custom_method(id, window, cx);
        let draft = &self.drafts[id];
        if draft.editing_custom_method {
            return;
        }
        // O ambiente é o que estava ativo no clique: trocá-lo durante o envio não muda este envio.
        let environment = self.active_environment;
        let environment_name = self.environment_name(cx);
        let screen = self.screen_for(environment, cx);
        let edit = match self.scope_batch_error(cx) {
            Some(detail) => Err(SendError {
                title: "Requisição não enviada",
                detail,
            }),
            None => draft.edit(cx).map_err(|detail| SendError {
                title: "Requisição não enviada",
                detail,
            }),
        };
        let network = self.network.state.clone();
        let cancel = CancelHandle::new();
        let request_cancel = cancel.clone();
        let after_cancel = cancel.clone();
        let answered = Arc::new(AtomicBool::new(false));
        let answered_flag = answered.clone();
        let live = LiveStream::new();
        let log = Arc::clone(&live.log);
        let streaming = Arc::clone(&live.streaming);
        let alive = Arc::downgrade(&live.alive);
        let before = match edit {
            Err(error) => Before::Ready(Box::new(Err(error))),
            Ok(edit) if is_blank_script(&edit.form.script_before) => Before::Ready(Box::new(
                self.prepared_send(&edit, &screen, environment, cx)
                    .map(|(outgoing, snapshot)| (edit, outgoing, snapshot)),
            )),
            Ok(edit) => match self.store.script_plan(&edit, &screen) {
                Ok(plan) => {
                    let job = ScriptJob::new(
                        Phase::Before,
                        edit.form.script_before.clone(),
                        plan,
                        environment.is_some(),
                        cancel.clone(),
                    );
                    Before::Script {
                        job: Box::new(job),
                        edit: Box::new(edit),
                    }
                }
                Err(detail) => Before::Ready(Box::new(Err(SendError {
                    title: "Requisição não enviada",
                    detail,
                }))),
            },
        };
        self.drafts[id].scripts = ScriptRun::default();
        self.drafts[id].scripts_serial = crate::response_view::next_serial();
        let task = cx.spawn_in(window, async move |view, cx| {
            let outcome = async {
                // Com script de antes, o envio só é montado depois dele, na thread da janela.
                let (edit, outgoing, snapshot) = match before {
                    Before::Ready(ready) => (*ready)?,
                    Before::Script { job, edit } => {
                        let run = cx
                            .background_executor()
                            .spawn(async move { run_script(*job) })
                            .await;
                        let finished = view.update_in(cx, |this, window, cx| {
                            this.finish_before(id, environment, *edit, run, window, cx)
                        });
                        match finished {
                            Ok(finished) => finished?,
                            Err(_) => {
                                return Err(SendError {
                                    title: "Requisição não enviada",
                                    detail: "A janela foi fechada antes do envio.".to_owned(),
                                });
                            }
                        }
                    }
                };
                // A leitura do cofre pode bloquear: fica fora da thread da interface.
                let Prepared {
                    request,
                    upload,
                    credentials,
                    secrets,
                    redactor,
                } = cx
                    .background_executor()
                    .spawn(async move { outgoing.prepare(system_vault()) })
                    .await
                    .map_err(|mut error| {
                        if error.title == "Variável não definida" {
                            error.detail =
                                format!("{} Ambiente: {environment_name}.", error.detail);
                        }
                        error
                    })?;
                // O retrato mascarado sai antes de a requisição ser movida para o envio.
                let with_upload = upload.is_some();
                let (request, sent, masker, credentials) = cx
                    .background_executor()
                    .spawn(async move {
                        let masker = Redactor::new(&secrets, &credentials);
                        let mut sent = SentRequest::new(&request, &masker);
                        if with_upload {
                            sent.body = Some("Arquivo ou multipart: veja a aba Prévia.".to_owned());
                        }
                        (request, sent, masker, credentials)
                    })
                    .await;
                let recording = snapshot.map(|snapshot| {
                    let dispatch = Dispatch {
                        url: request.url.to_string(),
                        credentials: credentials.clone(),
                        redactor: redactor.clone(),
                        sent_at: SystemTime::now(),
                    };
                    Workbench::record_dispatch(snapshot, dispatch, view.clone(), cx)
                });
                let opened = cx
                    .background_executor()
                    .spawn(live_http::open(
                        request,
                        upload,
                        request_cancel,
                        network,
                        recorder(Arc::clone(&log)),
                    ))
                    .await;
                // `streamed` é o número de eventos descartados, quando a resposta foi stream.
                let (exchange, ended, streamed) = match opened {
                    live_http::Opened::Complete(outcome, result) => {
                        if let Some(recording) = recording {
                            let duration = result
                                .as_ref()
                                .ok()
                                .map(|exchange| Duration::from_millis(exchange.duration_ms as u64));
                            // A cópia já vem cortada no limite do histórico, e só é gravada se a opção estiver ligada.
                            let response = result.as_ref().ok().map(|exchange| {
                                myhttp_history::ResponseCopy::new(
                                    exchange.status,
                                    &exchange.headers,
                                    exchange.body(),
                                )
                            });
                            recording.finish_with_response(outcome, duration, response);
                        }
                        let exchange = result.map_err(|mut error| {
                            error.detail = redactor.redact_text(&error.detail);
                            error
                        })?;
                        (exchange, None, None)
                    }
                    live_http::Opened::Stream(opened) => {
                        // A lista aparece já; o fim chega quando o stream termina, cai ou é cancelado.
                        streaming.store(true, Ordering::Release);
                        // Sem evento ainda, a tela também precisa trocar "Enviando…" pela lista.
                        let _ = view.update(cx, |_, cx| cx.notify());
                        let head = opened.head().clone();
                        let StreamEnd {
                            received_bytes,
                            total,
                            error,
                            rest,
                        } = cx.background_executor().spawn(opened.finish()).await;
                        // O texto recebido é o dos eventos guardados mais o bloco que não chegou
                        // ao fim (sem linha em branco): o que o transporte devolveu como resto.
                        let read = Arc::clone(&log);
                        let (dropped, wire) = cx
                            .background_executor()
                            .spawn(async move {
                                read.lock().map_or((0, String::new()), |mut log| {
                                    log.set_rest(rest);
                                    (log.dropped(), log.received_text())
                                })
                            })
                            .await;
                        let ended = error.map(|error| redactor.redact_text(error.message()));
                        // Os bytes do histórico são os da rede; a duração conta do envio ao fim. O texto do
                        // stream não é guardado: pode estar incompleto.
                        if let Some(recording) = recording {
                            recording.finish_with_response(
                                Outcome::Response {
                                    status: head.status,
                                    version: head.version,
                                    size: received_bytes,
                                },
                                Some(total),
                                None,
                            );
                        }
                        let exchange = cx
                            .background_executor()
                            .spawn(async move {
                                Exchange::from_http(HttpResponse {
                                    status: head.status,
                                    reason: head.reason,
                                    version: head.version,
                                    final_url: head.final_url,
                                    redirects: head.redirects,
                                    headers: head.headers,
                                    body: wire.into_bytes(),
                                    content_type: head.content_type,
                                    timing: ResponseTiming {
                                        ttfb: head.timing.ttfb,
                                        total,
                                    },
                                })
                            })
                            .await;
                        (exchange, ended, Some(dropped))
                    }
                };
                answered_flag.store(true, Ordering::Release);
                // Depois da resposta: o script roda em segundo plano, e a resposta aparece mesmo se ele falhar.
                // Num stream que caiu ou foi cancelado, a resposta é parcial e o script não roda.
                if ended.is_none() && !is_blank_script(&edit.form.script_after) {
                    let job = view.update_in(cx, |this, _window, cx| {
                        let plan = this.after_plan(id, environment, &edit, cx)?;
                        Some(
                            ScriptJob::new(
                                Phase::After,
                                edit.form.script_after.clone(),
                                plan,
                                environment.is_some(),
                                after_cancel,
                            )
                            .after_response(script_response(&exchange), redactor.clone()),
                        )
                    });
                    if let Ok(Some(job)) = job {
                        let mut run = cx
                            .background_executor()
                            .spawn(async move { run_script(job) })
                            .await;
                        if let Some(dropped) = streamed.filter(|dropped| *dropped > 0) {
                            run.report.notes.push(format!(
                                "O stream teve {dropped} evento(s) antigos descartados: res.text traz só os guardados."
                            ));
                        }
                        let _ = view.update_in(cx, |this, window, cx| {
                            this.finish_after(id, environment, &edit, run, window, cx)
                        });
                    }
                }
                let graphql = edit.form.body_kind == BodyKind::GraphQl;
                let stream = streamed.map(|_| ended);
                let done = cx
                    .background_executor()
                    .spawn(async move {
                        let prepared = response_model::Prepared::new(&exchange, sent, &masker, graphql);
                        Done {
                            exchange: Arc::new(exchange),
                            prepared,
                            stream,
                        }
                    })
                    .await;
                Ok::<_, SendError>(done)
            }
            .await;
            let _ = view.update(cx, |this, cx| {
                let draft = &mut this.drafts[id];
                // O estado de stream (rolagem e evento aberto) passa para a resposta final.
                let carried = match &mut draft.response {
                    ResponseState::Sending(pending) => Some(pending.live.body.take()),
                    _ => None,
                };
                draft.response_tab = ResponseTab::Body;
                draft.response_view = ResponseView::Pretty;
                draft.response = match outcome {
                    Ok(done) => {
                        let inspection = match (done.stream, carried) {
                            (Some(ended), Some(mut body)) => {
                                // Último passo com o registro já fechado: a lista mostra tudo o que ficou.
                                body.ended = ended;
                                if body.settle() {
                                    body.to_end();
                                }
                                Inspection::streamed(done.prepared, body)
                            }
                            _ => Inspection::new(done.prepared),
                        };
                        ResponseState::Complete(done.exchange, Box::new(inspection))
                    }
                    Err(error) => ResponseState::Error(error),
                };
                cx.notify();
            });
        });
        let redraw = cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor().timer(REDRAW_EVERY).await;
                if alive.upgrade().is_none() {
                    break;
                }
                if view
                    .update(cx, |this, cx| this.stream_tick(id, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.drafts[id].response = ResponseState::Sending(Box::new(PendingSend {
            _task: task,
            _redraw: redraw,
            cancel,
            answered,
            live,
        }));
        self.reveal_response_in_narrow_window(window);
        cx.notify();
    }

    /// Em janela baixa, a área central rola e a resposta pode ficar abaixo da dobra.
    /// Ao iniciar um envio, traz o cabeçalho da resposta para a vista.
    fn reveal_response_in_narrow_window(&self, window: &Window) {
        let padding = window_paddings(window);
        let width = window.viewport_size().width - padding.left - padding.right;
        if width >= px(crate::NARROW_WIDTH) {
            return;
        }
        let scroll = &self.workbench_scroll;
        let max_offset = scroll.max_offset().y;
        if max_offset <= px(0.) {
            return;
        }
        let Some(top) = self.response_top.get() else {
            return;
        };
        let offset = scroll.offset();
        let Some(target) = reveal_offset_y(top, scroll.bounds(), offset.y, max_offset) else {
            return;
        };
        scroll.set_offset(point(offset.x, target));
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current_request() else {
            return;
        };
        let response = &mut self.drafts[id].response;
        if let ResponseState::Sending(pending) = &*response
            && (pending.answered.load(Ordering::Acquire) || pending.live.is_streaming())
        {
            // Com a resposta na mão, só o script de depois pode estar rodando: ele para sozinho,
            // e a resposta continua na tela com o erro dele. Com um stream chegando, o cancelamento
            // encerra a conexão; o que já chegou fica na tela, e a tarefa monta a resposta parcial.
            pending.cancel.cancel();
            cx.notify();
            return;
        }
        if matches!(response, ResponseState::Sending(_))
            && let ResponseState::Sending(task) =
                std::mem::replace(response, ResponseState::Cancelled)
        {
            drop(task);
            cx.notify();
        }
    }

    pub fn response_panel(&self, cx: &Context<Self>) -> Div {
        let draft = self.draft();
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .min_h(px(41.))
            .flex_none()
            .gap_x(px(20.))
            .gap_y(px(4.))
            .px_5()
            .border_t_1()
            .border_b_1()
            .border_color(rgb(BORDER));
        let mut heading = header.child(
            div()
                .id("response-title")
                .role(Role::Heading)
                .aria_label("Resposta")
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Resposta"),
        );
        let response_top = self.response_top.clone();
        let mut panel = div()
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                canvas(
                    move |bounds, _, _| response_top.set(Some(bounds.top())),
                    |_, _, _, _| {},
                )
                .h(px(0.)),
            );
        if let ResponseState::Complete(exchange, inspection) = &draft.response {
            // As linhas do corpo que continuam na tela se registram de novo ao serem pintadas.
            inspection.selection.borrow_mut().clear();
            let serial = inspection.serial;
            heading = heading
                .child(
                    tab_button(
                        "response-body",
                        "Corpo",
                        draft.response_tab == ResponseTab::Body,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.draft_mut().response_tab = ResponseTab::Body;
                        cx.notify();
                    })),
                )
                .child(
                    tab_button(
                        "response-headers",
                        "Cabeçalhos",
                        draft.response_tab == ResponseTab::Headers,
                    )
                    .accessibility_label("Cabeçalhos da resposta")
                    .child(
                        div()
                            .text_color(rgb(TEXT_SUBTLE))
                            .child(format!(" ({})", exchange.headers.len())),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.draft_mut().response_tab = ResponseTab::Headers;
                        cx.notify();
                    })),
                )
                .child(
                    tab_button(
                        "response-details-tab",
                        "Detalhes",
                        draft.response_tab == ResponseTab::Details,
                    )
                    .accessibility_label("Detalhes da troca")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.draft_mut().response_tab = ResponseTab::Details;
                        cx.notify();
                    })),
                )
                // Com scripts que rodaram, a aba aparece antes do espaço; o rótulo diz o resultado.
                .when_some(scripts_label(&draft.scripts), |bar, (suffix, failed)| {
                    bar.child(
                        tab_button(
                            "response-scripts",
                            "Scripts",
                            draft.response_tab == ResponseTab::Scripts,
                        )
                        .accessibility_label(format!("Scripts{suffix}"))
                        .child(
                            div()
                                .text_color(rgb(if failed { DANGER } else { TEXT_SUBTLE }))
                                .child(suffix),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.draft_mut().response_tab = ResponseTab::Scripts;
                            cx.notify();
                        })),
                    )
                })
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .min_w_0()
                        .whitespace_nowrap()
                        .gap_x(px(14.))
                        .gap_y(px(4.))
                        .text_size(px(12.))
                        .text_color(rgb(TEXT_MUTED))
                        .child(
                            div()
                                .id("response-http-status")
                                .role(Role::Status)
                                .aria_label(exchange.status_text.clone())
                                .px_2()
                                .py(px(3.))
                                .rounded(px(4.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .bg(rgb(if exchange.status < 400 {
                                    SUCCESS_BG
                                } else {
                                    DANGER_BG
                                }))
                                .text_color(rgb(if exchange.status < 400 {
                                    SUCCESS
                                } else {
                                    DANGER
                                }))
                                .child(exchange.status_text.clone()),
                        )
                        .child(format!("{} ms", exchange.duration_ms))
                        .child(exchange.http_version)
                        .child(size_label(exchange.body_len() as u64)),
                );
            panel = panel.child(heading);
            if inspection.graphql_errors() {
                panel = panel.child(
                    div()
                        .px_5()
                        .pt_2()
                        .text_size(px(12.))
                        .text_color(rgb(TEXT_MUTED))
                        .child(
                            "A resposta do GraphQL traz \"errors\" com status 200. Os detalhes estão no corpo.",
                        ),
                );
            }
            return panel.child(match draft.response_tab {
                ResponseTab::Body => self
                    .response_body(exchange, inspection, cx)
                    .into_any_element(),
                ResponseTab::Details => self
                    .response_details(exchange, inspection, cx)
                    .into_any_element(),
                ResponseTab::Scripts => {
                    scripts_view(&draft.scripts, draft.scripts_serial, true).into_any_element()
                }
                ResponseTab::Headers => {
                    div()
                        .id("received-headers")
                        .role(Role::List)
                        .aria_label("Cabeçalhos recebidos")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_5()
                        .py_3()
                        .font_family(MONO)
                        .text_size(px(CODE_SIZE))
                        .children(exchange.headers.iter().enumerate().map(
                            |(index, (key, value))| {
                                div()
                                    .id(("received-header", index))
                                    .role(Role::ListItem)
                                    .aria_label(format!("{key}: {value}"))
                                    .flex()
                                    .gap_3()
                                    .py(px(7.))
                                    .border_b_1()
                                    .border_color(rgb(BORDER_RESPONSE))
                                    .child(
                                        div()
                                            .w(px(220.))
                                            .max_w(relative(0.5))
                                            .flex_none()
                                            .text_color(rgb(ACCENT_TEXT))
                                            .child(key.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_color(rgb(TEXT_SECONDARY))
                                            .child(selectable(
                                                "cabecalho-recebido",
                                                serial,
                                                index,
                                                value.clone(),
                                            )),
                                    )
                            },
                        ))
                        .into_any_element()
                }
            });
        }
        // Com o stream chegando, a tela mostra os eventos já recebidos, sem esperar o fim.
        if let ResponseState::Sending(pending) = &draft.response
            && pending.live.is_streaming()
            && let Some(id) = self.current_request()
        {
            return panel.child(heading).child(self.stream_panel(
                &pending.live.body,
                id,
                false,
                true,
                None,
                cx,
            ));
        }
        panel.child(heading).child(match &draft.response {
            ResponseState::Idle => response_message(None, "Clique em Enviar para ver a resposta."),
            ResponseState::Sending(_) => div()
                .id("response-progress")
                .role(Role::Status)
                .aria_label("Enviando requisição…")
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .text_color(rgb(TEXT_MUTED))
                .child(Spinner::new().with_size(px(16.)).color(rgb(ACCENT).into()))
                .child("Enviando requisição…"),
            // Com o script de antes já rodado, o que ele registrou sai junto da mensagem.
            ResponseState::Cancelled => match &draft.scripts.before {
                Some(report) => message_with_scripts(
                    "Envio cancelado",
                    TEXT,
                    "O envio foi cancelado antes da resposta.".to_owned(),
                    report,
                    draft.scripts_serial,
                ),
                None => response_message(
                    Some(("Envio cancelado", TEXT)),
                    "O envio foi cancelado antes da resposta.",
                ),
            },
            ResponseState::Error(error) => match &draft.scripts.before {
                Some(report) => message_with_scripts(
                    error.title,
                    DANGER,
                    error.detail.clone(),
                    report,
                    draft.scripts_serial,
                ),
                None => response_message(Some((error.title, DANGER)), error.detail.clone()),
            },
            ResponseState::Complete(..) => unreachable!(),
        })
    }
}

impl Workbench {
    /// Monta o envio sem script de antes: o que sai, e o histórico do que sai.
    fn prepared_send(
        &self,
        edit: &Edit,
        screen: &Screen,
        environment: Option<usize>,
        cx: &App,
    ) -> Result<(Outgoing, Option<Snapshot>), SendError> {
        let snapshot = self.history_snapshot(edit, screen, environment, cx);
        let outgoing = self.store.outgoing(edit, screen)?;
        Ok((outgoing, snapshot))
    }

    /// Com o script de antes rodado: aplica o `req` e o `env` dele e monta o envio. Se o script
    /// falhou, nada é enviado nem gravado.
    fn finish_before(
        &mut self,
        id: usize,
        environment: Option<usize>,
        mut edit: Edit,
        run: ScriptResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(Edit, Outgoing, Option<Snapshot>), SendError> {
        let ScriptResult {
            mut report,
            changes,
            request,
            secrets,
        } = run;
        if let Some(failure) = &report.failure {
            let detail = failure_text(failure);
            self.drafts[id].scripts.before = Some(report);
            return Err(SendError {
                title: "Script de antes falhou",
                detail,
            });
        }
        // O `req` que o script viu é o do clique: é a base para descobrir o que ele mudou.
        let input = script_request(&edit.form);
        if let Err(error) = self.script_edit(id, &mut edit, &input, request.as_ref()) {
            self.drafts[id].scripts.before = Some(report);
            return Err(error);
        }
        report
            .notes
            .extend(self.write_script_env(environment, &changes, &edit, window, cx));
        self.drafts[id].scripts.before = Some(report);
        let screen = self.screen_for(environment, cx);
        // Os sensíveis que o script leu ou gravou saem mascarados também quando o `req` os copiou.
        let outgoing = self
            .store
            .outgoing(&edit, &screen)?
            .with_secrets(secrets.clone());
        let snapshot = self
            .history_snapshot(&edit, &screen, environment, cx)
            .map(|snapshot| snapshot.with_secrets(secrets));
        Ok((edit, outgoing, snapshot))
    }

    /// Copia para o envio o `req` que o script mudou, e valida o formulário resultante. Não grava nada.
    fn script_edit(
        &self,
        id: usize,
        edit: &mut Edit,
        input: &myhttp_script::ScriptRequest,
        request: Option<&myhttp_script::ScriptRequest>,
    ) -> Result<(), SendError> {
        if let Some(request) = request {
            apply_script_request(edit, input, request).map_err(|detail| SendError {
                title: "Requisição não enviada",
                detail,
            })?;
        }
        *edit = self.current_edit(id, edit);
        self.store
            .edited(edit)
            .map(|_| ())
            .map_err(|detail| SendError {
                title: "Requisição não enviada",
                detail,
            })
    }

    /// `edit` com a posição atual da aba: a árvore pode ter movido a requisição durante o envio.
    fn current_edit(&self, id: usize, edit: &Edit) -> Edit {
        let draft = &self.drafts[id];
        Edit {
            slot: draft.slot,
            collection_id: draft.collection_id.clone(),
            base: draft.base.clone(),
            ..edit.clone()
        }
    }

    /// O que o script de depois lê, na thread da janela. Uma falha de montagem vira o resultado dele.
    fn after_plan(
        &mut self,
        id: usize,
        environment: Option<usize>,
        edit: &Edit,
        cx: &App,
    ) -> Option<ScriptPlan> {
        let screen = self.screen_for(environment, cx);
        let current = self.current_edit(id, edit);
        match self.store.script_plan(&current, &screen) {
            Ok(plan) => Some(plan),
            Err(message) => {
                self.drafts[id].scripts.after = Some(ScriptReport {
                    failure: Some(ScriptFailure {
                        message,
                        line: None,
                    }),
                    ..ScriptReport::default()
                });
                None
            }
        }
    }

    /// Com o script de depois rodado: grava o `env` dele e guarda o resultado. A resposta não muda.
    fn finish_after(
        &mut self,
        id: usize,
        environment: Option<usize>,
        edit: &Edit,
        run: ScriptResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ScriptResult {
            mut report,
            changes,
            ..
        } = run;
        let current = self.current_edit(id, edit);
        report
            .notes
            .extend(self.write_script_env(environment, &changes, &current, window, cx));
        self.drafts[id].scripts.after = Some(report);
        cx.notify();
    }

    /// Grava na tela o `env` que um script pediu, e depois no arquivo, em uma só gravação.
    /// Devolve os avisos, que nunca trazem o valor.
    fn write_script_env(
        &mut self,
        environment: Option<usize>,
        changes: &[EnvChange],
        edit: &Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        if changes.is_empty() {
            return Vec::new();
        }
        let Some(id) = environment else {
            return vec!["Escolha um ambiente para o script gravar variáveis.".to_owned()];
        };
        self.show_script_env(id, changes, window, cx);
        let names: Vec<&str> = changes
            .iter()
            .filter(|(_, value)| value.is_some())
            .map(|(name, _)| name.as_str())
            .collect();
        let screen = self.screen_for(environment, cx);
        let mut notes: Vec<String> = self
            .store
            .shadowed_names(edit, &screen, &names)
            .iter()
            .map(|name| {
                format!(
                    "A variável \"{name}\" é definida pela requisição e vence o ambiente: o valor gravado não vale neste envio."
                )
            })
            .collect();
        if let Some(slot) = self.environments[id].slot
            && let Err(error) = self.store.save_script_env(slot, changes)
        {
            notes.push(format!(
                "O valor está na tela, mas o ambiente não foi gravado no arquivo. {error}"
            ));
        }
        notes
    }
}

/// A resposta como o script de depois a vê.
fn script_response(exchange: &Exchange) -> ScriptResponse {
    ScriptResponse {
        status: exchange.status,
        headers: exchange.headers.clone(),
        text: String::from_utf8_lossy(&exchange.bytes).into_owned(),
        tempo: u64::try_from(exchange.duration_ms).unwrap_or(u64::MAX),
    }
}

/// Calcula o novo deslocamento vertical para deixar o cabeçalho da resposta à vista.
/// `response_top` está em coordenadas da janela e já inclui o deslocamento atual;
/// `viewport` é a área rolável, também em coordenadas da janela.
fn reveal_offset_y(
    response_top: Pixels,
    viewport: Bounds<Pixels>,
    offset_y: Pixels,
    max_offset: Pixels,
) -> Option<Pixels> {
    if response_top >= viewport.top() && response_top + px(41.) <= viewport.bottom() {
        return None;
    }
    Some((offset_y + viewport.top() - response_top).clamp(-max_offset, px(0.)))
}

fn response_message(
    title: Option<(&'static str, u32)>,
    detail: impl Into<SharedString>,
) -> Stateful<Div> {
    let detail = detail.into();
    let label = title.map_or_else(
        || detail.clone(),
        |(title, _)| format!("{title}. {detail}").into(),
    );
    div()
        .id("response-message")
        .role(Role::Status)
        .aria_label(label)
        .flex_1()
        .flex()
        .flex_col()
        .justify_center()
        .items_center()
        .gap(px(6.))
        .px_5()
        .text_center()
        .when_some(title, |box_, (title, color)| {
            box_.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(color))
                    .child(title),
            )
        })
        .child(div().text_color(rgb(TEXT_MUTED)).child(detail))
}

#[cfg(test)]
mod tests {
    use super::reveal_offset_y;
    use gpui_kit::{Bounds, Pixels, point, px, size};

    fn viewport() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(100.)), size(px(400.), px(300.)))
    }

    #[test]
    fn sem_rolagem_rola_ate_a_resposta() {
        assert_eq!(
            reveal_offset_y(px(450.), viewport(), px(0.), px(1000.)),
            Some(px(-350.))
        );
    }

    #[test]
    fn ja_rolado_com_a_resposta_a_vista_nao_mexe() {
        assert_eq!(
            reveal_offset_y(px(150.), viewport(), px(-350.), px(1000.)),
            None
        );
    }

    #[test]
    fn rolado_pela_metade_corrige_o_alvo_pelo_deslocamento() {
        // Conteúdo a 700 px; com -300 px de rolagem, o topo aparece a 400 px na janela.
        assert_eq!(
            reveal_offset_y(px(400.), viewport(), px(-300.), px(1000.)),
            Some(px(-600.))
        );
    }

    #[test]
    fn limite_no_fim() {
        assert_eq!(
            reveal_offset_y(px(800.), viewport(), px(-100.), px(500.)),
            Some(px(-500.))
        );
    }
}
