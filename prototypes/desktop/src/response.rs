use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

use gpui_kit::component::{Sizable, window_paddings};
use gpui_kit::{component::spinner::Spinner, prelude::*, *};
use myhttp_transport::CancelHandle;

use crate::{
    RequestTab, TabKey, Workbench, action,
    auth_response::{AuthContext, contextualize, describe_auth},
    body::size_label,
    demo::{Exchange, SendError, simulate_prepared},
    environments::EnvironmentPopup,
    live_http,
    redaction::{Redactor, SentRequest},
    response_model,
    response_view::Inspection,
    store::{Dispatch, Prepared, simulated_vault, system_vault},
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
        let live_http = self.live_http;
        let network = self.network.state.clone();
        // Só o envio real vai para o histórico.
        let snapshot = match &edit {
            Ok(edit) if live_http => self.history_snapshot(edit, &screen, cx),
            _ => None,
        };
        let outgoing = edit.and_then(|edit| self.store.outgoing(&edit, &screen));
        let environment_id = self.active_environment;
        let cancel = CancelHandle::new();
        let request_cancel = cancel.clone();
        let task = cx.spawn(async move |view, cx| {
            let outcome = async {
                if !live_http {
                    cx.background_executor()
                        .timer(Duration::from_millis(650))
                        .await;
                }
                let outgoing = outgoing?;
                // A leitura do cofre pode bloquear: fica fora da thread da interface.
                let Prepared {
                    request,
                    upload,
                    auth,
                    credentials,
                    secrets,
                    redactor,
                } = cx
                    .background_executor()
                    .spawn(async move {
                        if live_http {
                            outgoing.prepare(system_vault())
                        } else {
                            outgoing.prepare(simulated_vault)
                        }
                    })
                    .await
                    .map_err(|mut error| {
                        if error.title == "Variável não definida" {
                            error.detail =
                                format!("{} Ambiente: {environment_name}.", error.detail);
                        }
                        error
                    })?;
                let authorization = describe_auth(&request, &auth, &redactor);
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
                let exchange = if live_http {
                    let recording = snapshot.map(|snapshot| {
                        let dispatch = Dispatch {
                            url: request.url.to_string(),
                            credentials: credentials.clone(),
                            redactor: redactor.clone(),
                            sent_at: SystemTime::now(),
                        };
                        Workbench::record_dispatch(snapshot, dispatch, view.clone(), cx)
                    });
                    let (sent, result) = cx
                        .background_executor()
                        .spawn(live_http::send(request, upload, request_cancel, network))
                        .await;
                    if let Some(recording) = recording {
                        let duration = result
                            .as_ref()
                            .ok()
                            .map(|exchange| Duration::from_millis(exchange.duration_ms as u64));
                        recording.finish(sent, duration);
                    }
                    result.map_err(|mut error| {
                        error.detail = redactor.redact_text(&error.detail);
                        error
                    })?
                } else if upload.is_some() {
                    Err(SendError {
                        title: "Simulação não envia arquivos",
                        detail: "Ative o modo HTTP real na barra superior para enviar arquivo ou multipart."
                            .to_owned(),
                    })?
                } else {
                    simulate_prepared(&request)?
                };
                let environment = environment_name.clone();
                let response = cx
                    .background_executor()
                    .spawn(async move {
                        let context =
                            contextualize(&exchange, &authorization, &environment, &credentials);
                        let prepared = response_model::Prepared::new(&exchange, sent, &masker);
                        (Arc::new(exchange), context.map(Box::new), prepared)
                    })
                    .await;
                Ok::<_, SendError>(response)
            }
            .await;
            let _ = view.update(cx, |this, cx| {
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
                    .response_details(exchange, inspection, cx)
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
