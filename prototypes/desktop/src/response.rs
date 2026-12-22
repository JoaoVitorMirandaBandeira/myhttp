use std::{sync::Arc, time::Duration};

use gpui_kit::component::Sizable;
use gpui_kit::{component::spinner::Spinner, prelude::*, *};
use myhttp_transport::CancelHandle;

use crate::{
    HttpMethod, RequestTab, TabKey, Workbench, action,
    auth_response::{AuthContext, contextualize, describe_auth},
    body::size_label,
    demo::{Exchange, SendError, simulate_prepared},
    environments::EnvironmentPopup,
    live_http,
    redaction::{Redactor, SentRequest},
    response_model::Prepared,
    response_view::Inspection,
    store::PreparedSend,
    tab_button,
    theme::*,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ResponseTab {
    Body,
    Headers,
    Details,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ResponseView {
    Pretty,
    Original,
    Tree,
}

pub enum ResponseState {
    Idle,
    Sending(PendingSend),
    /// Em 401 e 403, o contexto e o ambiente usado no envio.
    Complete(
        Arc<Exchange>,
        Option<(Box<AuthContext>, Option<usize>)>,
        Box<Inspection>,
    ),
    Error(SendError),
    Cancelled,
}

pub struct PendingSend {
    _task: Task<()>,
    cancel: CancelHandle,
}

impl Drop for PendingSend {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub struct HistoryEntry {
    request: usize,
    method: HttpMethod,
    name: SharedString,
    status: Option<u16>,
    at: String,
    environment: SharedString,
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
        let environment_name = self.environment_name(cx);
        let screen = self.screen(cx);
        let edit = draft.edit(cx).map_err(|detail| SendError {
            title: "Requisição não enviada",
            detail,
        });
        let prepared = edit
            .and_then(|edit| self.store.prepare(&edit, &screen))
            .map_err(|mut error| {
                if error.title == "Variável não definida" {
                    error.detail = format!("{} Ambiente: {environment_name}.", error.detail);
                }
                error
            });
        let live_http = self.live_http;
        let environment_id = self.active_environment;
        let mut history = HistoryEntry {
            request: id,
            method: draft.method.clone(),
            name: draft.name.read(cx).value(),
            status: None,
            at: String::new(),
            environment: environment_name,
        };
        let cancel = CancelHandle::new();
        let request_cancel = cancel.clone();
        let task = cx.spawn(async move |view, cx| {
            let outcome = async {
                if !live_http {
                    cx.background_executor()
                        .timer(Duration::from_millis(650))
                        .await;
                }
                let PreparedSend {
                    request,
                    auth,
                    credentials,
                    secrets,
                } = prepared?;
                let authorization = describe_auth(&request, &auth);
                // O retrato mascarado sai antes de a requisição ser movida para o envio.
                let (request, sent, redactor, credentials) = cx
                    .background_executor()
                    .spawn(async move {
                        let redactor = Redactor::new(&secrets, &credentials);
                        let sent = SentRequest::new(&request, &redactor);
                        (request, sent, redactor, credentials)
                    })
                    .await;
                let exchange = if live_http {
                    cx.background_executor()
                        .spawn(live_http::send(request, request_cancel))
                        .await?
                } else {
                    simulate_prepared(&request)?
                };
                let environment = history.environment.clone();
                let response = cx
                    .background_executor()
                    .spawn(async move {
                        let context =
                            contextualize(&exchange, &authorization, &environment, &credentials);
                        let prepared = Prepared::new(&exchange, sent, &redactor);
                        (Arc::new(exchange), context.map(Box::new), prepared)
                    })
                    .await;
                Ok(response)
            }
            .await;
            let _ = view.update(cx, |this, cx| {
                history.at = chrono::Local::now().format("%T").to_string();
                history.status = outcome.as_ref().ok().map(|(exchange, ..)| exchange.status);
                this.history.push_front(history);
                this.history.truncate(30);
                let draft = &mut this.drafts[id];
                draft.response_tab = ResponseTab::Body;
                draft.response_view = ResponseView::Pretty;
                draft.response = match outcome {
                    Ok((exchange, context, prepared)) => ResponseState::Complete(
                        exchange,
                        context.map(|context| (context, environment_id)),
                        Box::new(Inspection::new(prepared)),
                    ),
                    Err(error) => ResponseState::Error(error),
                };
                cx.notify();
            });
        });
        self.drafts[id].response = ResponseState::Sending(PendingSend {
            _task: task,
            cancel,
        });
        cx.notify();
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current_request() else {
            return;
        };
        let response = &mut self.drafts[id].response;
        if matches!(response, ResponseState::Sending(_))
            && let ResponseState::Sending(task) =
                std::mem::replace(response, ResponseState::Cancelled)
        {
            drop(task);
            cx.notify();
        }
    }

    pub fn history_list(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .when(self.history.is_empty(), |list| {
                list.child(
                    div()
                        .p_2()
                        .text_color(rgb(TEXT_MUTED))
                        .child("Nenhum envio ainda. Clique em Enviar em uma requisição."),
                )
            })
            .children(self.history.iter().enumerate().map(|(i, entry)| {
                let request = entry.request;
                let (status, color) = match entry.status {
                    Some(code) if (200..300).contains(&code) => (code.to_string(), SUCCESS),
                    Some(code) => (code.to_string(), DANGER),
                    None => ("erro".into(), DANGER),
                };
                action(("history-entry", i))
                    .accessibility_label(format!("Reabrir {} · {status}", entry.name))
                    .flex_col()
                    .items_start()
                    .gap(px(2.))
                    .px(px(10.))
                    .py_2()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_color(rgb(TEXT))
                            .child(
                                crate::method_label(&entry.method)
                                    .min_w_0()
                                    .w_auto()
                                    .max_w(px(64.)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(entry.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .text_color(rgb(color))
                                    .child(status),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .child(format!("{} · {}", entry.at, entry.environment)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.reopen(request, cx)))
            }))
    }

    pub fn response_panel(&self, cx: &Context<Self>) -> Div {
        let draft = self.draft();
        let mut heading = div()
            .flex()
            .items_center()
            .h(px(41.))
            .flex_none()
            .gap(px(20.))
            .px_5()
            .border_t_1()
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .id("response-title")
                    .role(Role::Heading)
                    .aria_label("Resposta")
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Resposta"),
            );
        let mut panel = div().size_full().min_h_0().min_w_0().flex().flex_col();
        if let ResponseState::Complete(exchange, auth, inspection) = &draft.response {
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
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .gap(px(14.))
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
                        .child(exchange.http_version.unwrap_or("Simulado"))
                        .child(size_label(exchange.body_len() as u64)),
                );
            panel = panel.child(heading);
            if let Some((auth, environment)) = auth {
                panel = panel.child(auth_banner(auth, *environment, cx));
            }
            return panel.child(match draft.response_tab {
                ResponseTab::Body => self
                    .response_body(exchange, inspection, cx)
                    .into_any_element(),
                ResponseTab::Details => self
                    .response_details(exchange, inspection)
                    .into_any_element(),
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
                                            .child(value.clone()),
                                    )
                            },
                        ))
                        .into_any_element()
                }
            });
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
            ResponseState::Cancelled => response_message(
                Some(("Envio cancelado", TEXT)),
                "O envio foi cancelado antes da resposta.",
            ),
            ResponseState::Error(error) => {
                response_message(Some((error.title, DANGER)), error.detail.clone())
            }
            ResponseState::Complete(..) => unreachable!(),
        })
    }
}

fn auth_banner(
    auth: &AuthContext,
    environment: Option<usize>,
    cx: &Context<Workbench>,
) -> Stateful<Div> {
    let btn = |id, label| {
        action(id)
            .h(px(28.))
            .px_3()
            .flex_none()
            .border_1()
            .border_color(rgb(DANGER_BANNER_BORDER))
            .text_color(rgb(DANGER_BANNER_TEXT))
            .child(label)
    };
    div()
        .id("response-auth-context")
        .flex()
        .flex_col()
        .gap_1()
        .mx_5()
        .mt_3()
        .px_3()
        .py_2()
        .flex_none()
        .max_h(relative(0.35))
        .overflow_y_scroll()
        .rounded(px(8.))
        .bg(rgb(DANGER_BANNER_BG))
        .border_1()
        .border_color(rgb(DANGER_BANNER_BORDER))
        .text_color(rgb(DANGER_BANNER_TEXT))
        .text_size(px(12.))
        .when_some(auth.message.as_ref(), |panel, message| {
            panel.child(div().child(format!("Mensagem do servidor: {message}")))
        })
        .child(div().child(format!(
            "Regra de autenticação: {} · Ambiente: {}",
            auth.authorization, auth.environment
        )))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .flex_none()
                .child(
                    btn("open-sent-environment", "Abrir ambiente").on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(id) = environment {
                                this.open_tab(TabKey::Environment(id), cx);
                            } else {
                                this.environment_popup = Some(EnvironmentPopup::Menu);
                                cx.notify();
                            }
                        },
                    )),
                )
                .child(
                    btn("show-sent-auth", "Ver autorização").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.draft_mut().request_tab = RequestTab::Auth;
                            cx.notify();
                        },
                    )),
                ),
        )
        .children(
            auth.challenges
                .iter()
                .map(|challenge| div().child(format!("WWW-Authenticate: {challenge}"))),
        )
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
