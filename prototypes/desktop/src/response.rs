use std::{sync::LazyLock, time::Duration};

use gpui_kit::component::Sizable;
use gpui_kit::{base::ToggleGroup, component::spinner::Spinner, prelude::*, *};
use myhttp_core::PreparedRequest;
use myhttp_transport::CancelHandle;
use regex::Regex;

use crate::{
    HttpMethod, Icon, IconName, RequestTab, TabKey, Workbench, action,
    body::{BodyKind, size_label},
    demo::{Exchange, Payload, SendError, SimulatedRequest, simulate},
    environments::{EnvironmentPopup, mask_token, resolve},
    live_http,
    store::AuthChoice,
    tab_button,
    theme::*,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ResponseTab {
    Body,
    Headers,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ResponseView {
    Pretty,
    Original,
}

pub enum ResponseState {
    Idle,
    Sending(PendingSend),
    Complete(Exchange, SendContext),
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

enum SendMode {
    Simulated(Result<Exchange, SendError>),
    Http(Result<PreparedRequest, SendError>),
}

pub struct SendContext {
    environment: Option<usize>,
    environment_name: SharedString,
    authorization: String,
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
    pub fn send(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current_request() else {
            return;
        };
        let draft = &self.drafts[id];
        if matches!(draft.response, ResponseState::Sending(_)) {
            return;
        }
        let variables = self.variables(cx);
        let url = resolve(&draft.url.read(cx).value(), &variables);
        let mut missing = url.missing.clone();
        let environment_name = self.environment_name(cx);
        let headers = draft.headers.try_values(cx);
        if self.live_http && headers.is_none() {
            self.drafts[id].response = ResponseState::Error(SendError {
                title: "Cabeçalhos inválidos",
                detail: "Corrija a edição em massa. Use Nome: valor em cada linha.".into(),
            });
            cx.notify();
            return;
        }
        let mut headers: Vec<_> = headers
            .unwrap_or_default()
            .into_iter()
            .map(|(key, value)| {
                let key = resolve(&key, &variables);
                let value = resolve(&value, &variables);
                missing.extend(key.missing);
                missing.extend(value.missing);
                (key.text, value.text)
            })
            .collect();
        if let Some(content_type) = draft.body.content_type(&headers) {
            let value = if draft.body.kind == BodyKind::FormData {
                // The demo inspects fields in memory. A transport will serialize multipart.
                format!("{content_type}; boundary=myhttp-demo")
            } else {
                content_type.to_owned()
            };
            headers.push(("Content-Type".into(), value));
        }
        let authorization = if let Some((_, explicit)) = headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("Authorization"))
        {
            if let Some(token) = explicit.strip_prefix("Bearer ") {
                format!("Bearer {}", mask_token(token))
            } else {
                "autorização mascarada".to_owned()
            }
        } else if draft.auth == AuthChoice::Bearer && !draft.token.read(cx).value().is_empty() {
            let token = resolve(&draft.token.read(cx).value(), &variables);
            missing.extend(token.missing.iter().cloned());
            headers.push(("Authorization".into(), format!("Bearer {}", token.text)));
            if token.missing.is_empty() {
                format!("Bearer {}", mask_token(&token.text))
            } else {
                format!("Bearer {} (não resolvido)", token.missing.join(", "))
            }
        } else if let Some(kind) = draft
            .preserved_auth
            .filter(|_| draft.auth == AuthChoice::Keep)
        {
            format!("autenticação \"{kind}\" não aplicada por esta janela")
        } else {
            "sem autenticação".to_owned()
        };
        let mode = if self.live_http {
            SendMode::Http(if let Some(variable) = missing.first() {
                Err(SendError {
                    title: "Variável não definida",
                    detail: format!("{variable} não existe no ambiente ativo."),
                })
            } else {
                live_http::prepare(
                    draft.method.as_str(),
                    &url.text,
                    &headers,
                    draft.body.kind != BodyKind::None,
                )
            })
        } else {
            let payload = match draft.body.kind {
                BodyKind::Binary => Payload::Binary,
                BodyKind::GraphQl => {
                    Payload::GraphQl(draft.body.payload(&variables, &environment_name, cx))
                }
                _ => Payload::Object(draft.body.payload(&variables, &environment_name, cx)),
            };
            SendMode::Simulated(simulate(SimulatedRequest {
                method: draft.method.as_str(),
                url: &url.text,
                missing_url_variable: url.missing.first().map(String::as_str),
                environment: &environment_name,
                headers: &headers,
                payload,
            }))
        };
        let send_context = SendContext {
            environment: self.active_environment,
            environment_name: environment_name.clone(),
            authorization,
        };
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
            let outcome = match mode {
                SendMode::Simulated(result) => {
                    cx.background_executor()
                        .timer(Duration::from_millis(650))
                        .await;
                    result
                }
                SendMode::Http(Ok(request)) => {
                    cx.background_executor()
                        .spawn(live_http::send(request, request_cancel))
                        .await
                }
                SendMode::Http(Err(error)) => Err(error),
            };
            let _ = view.update(cx, |this, cx| {
                history.at = chrono::Local::now().format("%T").to_string();
                history.status = outcome.as_ref().ok().map(|response| response.status);
                this.history.push_front(history);
                this.history.truncate(30);
                let draft = &mut this.drafts[id];
                draft.response_tab = ResponseTab::Body;
                draft.response_view = ResponseView::Pretty;
                draft.response = match outcome {
                    Ok(exchange) => ResponseState::Complete(exchange, send_context),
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
        if let ResponseState::Complete(exchange, send) = &draft.response {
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
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_none()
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
            if matches!(exchange.status, 401 | 403) {
                panel = panel.child(self.auth_banner(send, cx));
            }
            return panel.child(match draft.response_tab {
                ResponseTab::Body => self
                    .response_body(exchange, draft.response_view, cx)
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

    fn auth_banner(&self, send: &SendContext, cx: &Context<Self>) -> Div {
        let environment = send.environment;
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
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .mx_5()
            .mt_3()
            .px_3()
            .py(px(10.))
            .flex_none()
            .rounded(px(8.))
            .bg(rgb(DANGER_BANNER_BG))
            .border_1()
            .border_color(rgb(DANGER_BANNER_BORDER))
            .child(
                div()
                    .flex_1()
                    .min_w(px(150.))
                    .line_height(px(18.))
                    .child(format!(
                        "Enviado com o ambiente \"{}\" usando {}.",
                        send.environment_name, send.authorization
                    )),
            )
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
                btn("show-sent-auth", "Ver autorização").on_click(cx.listener(|this, _, _, cx| {
                    this.draft_mut().request_tab = RequestTab::Auth;
                    cx.notify();
                })),
            )
    }

    fn response_body(&self, exchange: &Exchange, view: ResponseView, cx: &Context<Self>) -> Div {
        let text = if view == ResponseView::Pretty {
            &exchange.formatted
        } else {
            &exchange.original
        };
        let body_empty = exchange.body_len() == 0;
        let modes = [
            (ResponseView::Pretty, "Formatado"),
            (ResponseView::Original, "Original"),
        ];
        let controls = div()
            .flex()
            .items_center()
            .flex_none()
            .gap_2()
            .py_2()
            .px_5()
            .child(
                ToggleGroup::new("body-view")
                    .flex()
                    .bg(rgb(BG_INPUT))
                    .rounded(px(6.))
                    .p(px(2.))
                    .children(modes.into_iter().enumerate().map(|(i, (mode, label))| {
                        action(("body-view-mode", i))
                            .rounded(px(4.))
                            .px(px(10.))
                            .py_1()
                            .text_size(px(12.))
                            .when(view == mode, |btn| {
                                btn.bg(rgb(BG_SEGMENT_ON)).text_color(rgb(TEXT))
                            })
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.draft_mut().response_view = mode;
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .px_2()
                    .text_size(px(11.))
                    .font_family(MONO)
                    .text_color(rgb(TEXT_MUTED))
                    .child(if body_empty {
                        "—"
                    } else if exchange.is_binary {
                        "Binário"
                    } else if exchange.is_json {
                        "JSON"
                    } else {
                        "Texto"
                    }),
            )
            .when(exchange.clipped, |controls| {
                controls.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Prévia parcial. Salve o corpo para ver todos os bytes."),
                )
            })
            .child(div().flex_1())
            .child(
                icon_button("copy-body", "Copiar corpo", IconName::Copy)
                    .disabled(exchange.is_binary)
                    .on_click({
                        let text = text.clone();
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                        }
                    }),
            )
            .child(
                icon_button("save-body", "Salvar corpo", IconName::Download)
                    .on_click(cx.listener(|this, _, _, cx| this.save_response(cx))),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(controls)
            .child(
                div()
                    .id("received-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_5()
                    .pb_4()
                    .font_family(MONO)
                    .text_size(px(CODE_SIZE))
                    .line_height(px(CODE_LINE))
                    .when(body_empty, |scroller| {
                        scroller.child(
                            div()
                                .mt_2()
                                .font_family("sans-serif")
                                .text_color(rgb(TEXT_MUTED))
                                .child("Resposta sem corpo."),
                        )
                    })
                    .when(exchange.is_binary, |scroller| {
                        scroller.child(
                            div()
                                .mt_2()
                                .text_color(rgb(TEXT_MUTED))
                                .child("Corpo binário. Use Salvar corpo para exportar o arquivo."),
                        )
                    })
                    .when(
                        !body_empty
                            && !exchange.is_binary
                            && (view == ResponseView::Original || !exchange.is_json),
                        |scroller| {
                            scroller
                                .whitespace_normal()
                                .text_color(rgb(TEXT_SECONDARY))
                                .child(text.clone())
                        },
                    )
                    .when(
                        !body_empty && exchange.is_json && view == ResponseView::Pretty,
                        |scroller| {
                            scroller.children(text.lines().enumerate().map(|(i, line)| {
                                div()
                                    .flex()
                                    .child(
                                        div()
                                            .w(px(32.))
                                            .flex_none()
                                            .text_color(rgb(TEXT_SUBTLE))
                                            .child((i + 1).to_string()),
                                    )
                                    .child(div().flex_1().min_w_0().child(json_line(line)))
                            }))
                        },
                    ),
            )
    }

    fn save_response(&mut self, cx: &mut Context<Self>) {
        let draft = self.draft();
        let ResponseState::Complete(exchange, _) = &draft.response else {
            return;
        };
        let body = exchange.bytes.clone().unwrap_or_else(|| {
            if draft.response_view == ResponseView::Pretty {
                exchange.formatted.as_bytes().to_vec()
            } else {
                exchange.original.as_bytes().to_vec()
            }
        });
        let name = if exchange.is_json {
            "resposta.json"
        } else if exchange.is_binary {
            "resposta.bin"
        } else {
            "resposta.txt"
        };
        let directory = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&directory, Some(name));
        let executor = cx.background_executor().clone();
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(path))) = receiver.await {
                executor
                    .spawn(async move {
                        if let Err(error) = std::fs::write(path, body) {
                            eprintln!("Não foi possível salvar o corpo: {error}");
                        }
                    })
                    .await;
            }
        })
        .detach();
    }
}

fn icon_button(id: &'static str, label: &'static str, icon: IconName) -> gpui_kit::base::Button {
    action(id)
        .size(px(28.))
        .accessibility_label(label)
        .child(Icon::new(icon).size(px(14.)))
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

fn json_line(line: &str) -> StyledText {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"("(?:[^"\\]|\\.)*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false|null)\b"#).unwrap()
    });
    let highlights = TOKENS.captures_iter(line).map(|capture| {
        let (range, color) = if let Some(string) = capture.get(1) {
            (
                string.range(),
                if capture.get(2).is_some() {
                    ACCENT_TEXT
                } else {
                    SUCCESS
                },
            )
        } else if let Some(number) = capture.get(3) {
            (number.range(), WARNING)
        } else {
            (capture.get(4).unwrap().range(), DANGER)
        };
        (
            range,
            HighlightStyle {
                color: Some(rgb(color).into()),
                ..Default::default()
            },
        )
    });
    StyledText::new(line.to_owned()).with_highlights(highlights)
}
