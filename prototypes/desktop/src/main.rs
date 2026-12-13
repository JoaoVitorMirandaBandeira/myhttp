mod demo;
mod pairs;

use std::{borrow::Cow, time::Duration};

use demo::{EXAMPLES, Exchange};
use gpui_kit::{
    base::Button,
    component::{
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        resizable::{h_resizable, resizable_panel, v_resizable},
        theme::{Theme, ThemeMode},
    },
    prelude::*,
    *,
};
use pairs::PairEditor;

const BACKGROUND: u32 = 0xfdfcfe;
const SIDEBAR: u32 = 0xf1eff7;
const PANEL: u32 = 0xfdfcfe;
const FIELD: u32 = 0xf7f5fa;
const HOVER: u32 = 0xe9e4f3;
const BORDER: u32 = 0xded9e8;
const TEXT: u32 = 0x211b2d;
const MUTED: u32 = 0x615970;
const ACCENT: u32 = 0x653bb2;
const ACCENT_BG: u32 = 0xe8ddf9;
const MINT: u32 = 0x176c52;
const RED: u32 = 0xa73153;

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok((path == "myhttp.png")
            .then(|| Cow::Borrowed(include_bytes!("../assets/myhttp.png").as_slice())))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(vec!["myhttp.png".into()])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestTab {
    Params,
    Auth,
    Headers,
    Body,
}

impl RequestTab {
    const ALL: [Self; 4] = [Self::Params, Self::Auth, Self::Headers, Self::Body];

    fn title(self) -> &'static str {
        match self {
            Self::Params => "Parâmetros",
            Self::Auth => "Autorização",
            Self::Headers => "Cabeçalhos",
            Self::Body => "Corpo",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResponseTab {
    Body,
    Headers,
}

impl ResponseTab {
    const ALL: [Self; 2] = [Self::Body, Self::Headers];

    fn title(self) -> &'static str {
        match self {
            Self::Body => "Corpo",
            Self::Headers => "Cabeçalhos",
        }
    }
}

enum ResponseState {
    Idle,
    Sending(Task<()>),
    Complete(Exchange),
    Error(&'static str),
    Cancelled,
}

struct Draft {
    method: &'static str,
    url: Entity<InputState>,
    parameters: PairEditor,
    token: Entity<InputState>,
    headers: PairEditor,
    body: Entity<TextareaState>,
    request_tab: RequestTab,
    response_tab: ResponseTab,
    response: ResponseState,
    _url_subscription: Subscription,
}

impl Draft {
    fn new(index: usize, window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let example = &EXAMPLES[index];
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://")
                .default_value(example.url)
        });
        let textarea = |window: &mut Window, cx: &mut Context<Workbench>, hint, text| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(5)
                    .placeholder(hint)
                    .default_value(text)
            })
        };
        let url_subscription =
            cx.subscribe_in(&url, window, move |this, _, event: &InputEvent, _, cx| {
                if this.active == index
                    && !this.open_tabs.is_empty()
                    && matches!(event, InputEvent::PressEnter { .. })
                {
                    this.send(cx);
                }
            });
        Self {
            method: example.method,
            url,
            parameters: PairEditor::new('=', example.params, window, cx),
            token: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Token de demonstração")
            }),
            headers: PairEditor::new(':', example.headers, window, cx),
            body: textarea(window, cx, "{ }", example.body),
            request_tab: if example.body.is_empty() {
                RequestTab::Params
            } else {
                RequestTab::Body
            },
            response_tab: ResponseTab::Body,
            response: if index == 0 {
                ResponseState::Complete(Exchange::for_example(example, example.params))
            } else {
                ResponseState::Idle
            },
            _url_subscription: url_subscription,
        }
    }
}

struct Workbench {
    filter: Entity<InputState>,
    drafts: [Draft; EXAMPLES.len()],
    open_tabs: Vec<usize>,
    active: usize,
    show_methods: bool,
    show_collections: bool,
    collection_open: bool,
    folders_open: [bool; 2],
    side_by_side: bool,
    show_inspector: bool,
    show_history: bool,
    history: Vec<(usize, u16)>,
    copied: bool,
    _filter_subscription: Subscription,
}

impl Workbench {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Buscar requisições no workspace"));
        let filter_subscription = cx.subscribe(&filter, |_, _, _: &InputEvent, cx| cx.notify());
        Self {
            filter,
            drafts: std::array::from_fn(|index| Draft::new(index, window, cx)),
            open_tabs: vec![0, 1],
            active: 0,
            show_methods: false,
            show_collections: true,
            collection_open: true,
            folders_open: [true; 2],
            side_by_side: false,
            show_inspector: true,
            show_history: false,
            history: Vec::new(),
            copied: false,
            _filter_subscription: filter_subscription,
        }
    }

    fn draft(&self) -> &Draft {
        &self.drafts[self.active]
    }

    fn draft_mut(&mut self) -> &mut Draft {
        &mut self.drafts[self.active]
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.open_tabs.contains(&index) {
            self.open_tabs.push(index);
        }
        self.active = index;
        self.show_methods = false;
        self.copied = false;
        cx.notify();
    }

    fn close_tab(&mut self, position: usize, cx: &mut Context<Self>) {
        let closed = self.open_tabs.remove(position);
        if matches!(self.drafts[closed].response, ResponseState::Sending(_)) {
            self.drafts[closed].response = ResponseState::Cancelled;
        }
        if closed == self.active {
            if let Some(&next) = self
                .open_tabs
                .get(position)
                .or_else(|| self.open_tabs.last())
            {
                self.select(next, cx);
            } else {
                self.show_collections = true;
            }
        }
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if matches!(self.draft().response, ResponseState::Sending(_)) {
            return;
        }
        self.show_methods = false;
        self.copied = false;
        let index = self.active;
        let draft = self.draft();
        let url = draft.url.read(cx).value();
        let parameters = draft.parameters.send_values(cx);
        let body = draft.body.read(cx).value();
        let mut headers = draft.headers.send_values(cx);
        let token = draft.token.read(cx).value();
        if !token.trim().is_empty() {
            headers.push_str(&format!("\nAuthorization: Bearer {}", token.trim()));
        }
        let outcome = Exchange::prepare(draft.method, &url, &parameters, &headers, &body);
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = view.update(cx, |this, cx| {
                this.drafts[index].response = match outcome {
                    Ok(exchange) => {
                        this.history.insert(0, (index, exchange.status));
                        this.history.truncate(20);
                        ResponseState::Complete(exchange)
                    }
                    Err(message) => ResponseState::Error(message),
                };
                cx.notify();
            });
        });
        self.draft_mut().response = ResponseState::Sending(task);
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let ResponseState::Sending(task) =
            std::mem::replace(&mut self.draft_mut().response, ResponseState::Cancelled)
        {
            drop(task);
            cx.notify();
        }
    }

    fn copy_response(&mut self, cx: &mut Context<Self>) {
        let draft = self.draft();
        if let ResponseState::Complete(exchange) = &draft.response {
            let text = match draft.response_tab {
                ResponseTab::Body => exchange.body.to_string(),
                ResponseTab::Headers => exchange.headers_text(),
            };
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.copied = true;
            cx.notify();
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .h(px(48.))
            .px_3()
            .flex_none()
            .border_b_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SIDEBAR))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_none()
                    .child(img("myhttp.png").size(px(28.)))
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(ACCENT))
                            .child("myhttp"),
                    )
                    .child(
                        div()
                            .ml_1()
                            .pl_3()
                            .border_l_1()
                            .border_color(rgb(BORDER))
                            .text_sm()
                            .child("Workspace local"),
                    ),
            )
            .child(
                field()
                    .min_w_0()
                    .w(px(350.))
                    .bg(rgb(BACKGROUND))
                    .child(Input::new(&self.filter).appearance(false)),
            )
            .child(
                control("environment", "Demonstração  ◈", false)
                    .h(px(29.))
                    .accessibility_label("Ver ambiente de demonstração")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_inspector = !this.show_inspector;
                        cx.notify();
                    })),
            )
    }

    fn inspector(&self) -> Div {
        let draft = self.draft();
        let (status, duration) = match &draft.response {
            ResponseState::Complete(exchange) => {
                (exchange.status_text, format!("{} ms", exchange.duration_ms))
            }
            _ => ("Aguardando resposta", String::new()),
        };
        let item = |key: &'static str, value: String| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .py_2()
                .border_b_1()
                .border_color(rgb(BORDER))
                .text_sm()
                .child(div().text_color(rgb(MUTED)).child(key))
                .child(value)
        };
        div()
            .w(px(232.))
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(FIELD))
            .border_l_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .px_3()
                    .flex()
                    .items_center()
                    .h(px(39.))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Inspetor"),
            )
            .child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Ambiente"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(ACCENT_BG))
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child("Demonstração local"),
                    )
                    .when(!self.open_tabs.is_empty(), |panel| {
                        panel.child(
                            div()
                                .mt_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Última resposta"),
                                )
                                .child(item("Estado", status.into()))
                                .when(!duration.is_empty(), |panel| {
                                    panel.child(item("Duração", duration))
                                }),
                        )
                    }),
            )
    }

    fn footer(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .h(px(32.))
            .px_2()
            .flex_none()
            .border_t_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SIDEBAR))
            .child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Respostas simuladas"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        control("toggle-collections", "Navegador", false)
                            .h(px(24.))
                            .text_xs()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_collections = !this.show_collections;
                                cx.notify();
                            })),
                    )
                    .child(
                        control(
                            "toggle-layout",
                            if self.side_by_side {
                                "Empilhar"
                            } else {
                                "Lado a lado"
                            },
                            false,
                        )
                        .h(px(24.))
                        .text_xs()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.side_by_side = !this.side_by_side;
                            cx.notify();
                        })),
                    )
                    .child(
                        control("toggle-inspector", "Inspetor", false)
                            .h(px(24.))
                            .text_xs()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_inspector = !this.show_inspector;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = self.filter.read(cx).value().to_lowercase();
        let searching = !filter.is_empty();
        let filtered = |item: &demo::Example| {
            item.name.to_lowercase().contains(&filter)
                || item.url.contains(&filter)
                || item.method.to_lowercase().contains(&filter)
        };
        let folders = ["Catálogo", "Conta"];
        let collection_expanded = self.collection_open || searching;

        let history = self.show_history && !searching;
        div()
            .id("collections")
            .w(px(240.))
            .flex_none()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SIDEBAR))
            .px_2()
            .py_1()
            .gap_2()
            .overflow_y_scroll()
            .child(
                tabs()
                    .child(
                        tab_button("collections-view", "Coleções", !history).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.show_history = false;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        tab_button("history-view", "Histórico", history).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.show_history = true;
                                this.filter
                                    .update(cx, |filter, cx| filter.set_value("", window, cx));
                                cx.notify();
                            },
                        )),
                    ),
            )
            .when(history, |sidebar| {
                sidebar.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .when(self.history.is_empty(), |list| {
                            list.child(
                                div()
                                    .p_2()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child("Nenhuma requisição enviada nesta sessão."),
                            )
                        })
                        .children(self.history.iter().copied().enumerate().map(
                            |(row, (index, status))| {
                                Button::new(("history-item", row))
                                    .justify_start()
                                    .gap_2()
                                    .h(px(30.))
                                    .px_2()
                                    .hover(|style| style.bg(rgb(HOVER)))
                                    .cursor_pointer()
                                    .text_sm()
                                    .child(
                                        div()
                                            .text_color(rgb(if status < 400 { MINT } else { RED }))
                                            .child(status.to_string()),
                                    )
                                    .child(div().truncate().child(EXAMPLES[index].name))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.select(index, cx)),
                                    )
                            },
                        )),
                )
            })
            .when(!history, |sidebar| {
                sidebar.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            tree_button("collection", collection_expanded, "API de demonstração")
                                .font_weight(FontWeight::SEMIBOLD)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.collection_open = !this.collection_open;
                                    cx.notify();
                                })),
                        )
                        .when(collection_expanded, |tree| {
                            tree.child(
                                div()
                                    .ml_3()
                                    .pl_2()
                                    .border_l_1()
                                    .border_color(rgb(BORDER))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .when(searching && !EXAMPLES.iter().any(filtered), |tree| {
                                        tree.child(
                                            div()
                                                .text_sm()
                                                .text_color(rgb(MUTED))
                                                .child("Nenhuma requisição encontrada"),
                                        )
                                    })
                                    .children(folders.into_iter().enumerate().filter_map(
                                        |(folder, name)| {
                                            let requests = EXAMPLES
                                                .iter()
                                                .enumerate()
                                                .filter(|(_, item)| {
                                                    item.group == name && filtered(item)
                                                })
                                                .collect::<Vec<_>>();
                                            if requests.is_empty() {
                                                return None;
                                            }
                                            let expanded = self.folders_open[folder] || searching;
                                            Some(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_1()
                                                    .child(
                                                        tree_button(
                                                            ("folder", folder),
                                                            expanded,
                                                            name,
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.folders_open[folder] =
                                                                    !this.folders_open[folder];
                                                                cx.notify();
                                                            },
                                                        )),
                                                    )
                                                    .when(expanded, |list| {
                                                        list.children(requests.into_iter().map(
                                                            |(index, item)| {
                                                                let draft = &self.drafts[index];
                                                                let selected = index == self.active
                                                                    && !self.open_tabs.is_empty();
                                                                Button::new(("request", index))
                                                                    .accessibility_label(format!(
                                                                        "{} {}",
                                                                        draft.method, item.name
                                                                    ))
                                                                    .justify_start()
                                                                    .gap_2()
                                                                    .ml_2()
                                                                    .px_2()
                                                                    .h(px(31.))
                                                                    .rounded_md()
                                                                    .bg(rgb(if selected {
                                                                        ACCENT_BG
                                                                    } else {
                                                                        SIDEBAR
                                                                    }))
                                                                    .hover(|style| {
                                                                        style.bg(rgb(HOVER))
                                                                    })
                                                                    .cursor_pointer()
                                                                    .child(method_label(
                                                                        draft.method,
                                                                    ))
                                                                    .child(
                                                                        div()
                                                                            .text_sm()
                                                                            .truncate()
                                                                            .child(item.name),
                                                                    )
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            this.select(index, cx)
                                                                        },
                                                                    ))
                                                            },
                                                        ))
                                                    }),
                                            )
                                        },
                                    )),
                            )
                        }),
                )
            })
    }

    fn open_requests(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("open-requests")
            .flex()
            .items_center()
            .flex_none()
            .overflow_x_scroll()
            .h(px(43.))
            .px_2()
            .bg(rgb(SIDEBAR))
            .border_b_1()
            .border_color(rgb(BORDER))
            .children(
                self.open_tabs
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(position, index)| {
                        let active = index == self.active;
                        let example = &EXAMPLES[index];
                        let method = self.drafts[index].method;
                        div()
                            .flex()
                            .items_center()
                            .flex_none()
                            .h_full()
                            .pr_1()
                            .bg(rgb(if active { PANEL } else { SIDEBAR }))
                            .border_r_1()
                            .border_b_2()
                            .border_color(rgb(if active { ACCENT } else { BORDER }))
                            .child(
                                Button::new(("tab-open", index))
                                    .accessibility_label(format!("Abrir aba {}", example.name))
                                    .h_full()
                                    .px_3()
                                    .gap_2()
                                    .justify_start()
                                    .cursor_pointer()
                                    .text_color(rgb(if active { TEXT } else { MUTED }))
                                    .hover(|style| style.bg(rgb(HOVER)))
                                    .child(method_label(method))
                                    .child(div().text_sm().child(example.name))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.select(index, cx)),
                                    ),
                            )
                            .child(
                                Button::new(("tab-close", index))
                                    .accessibility_label(format!("Fechar aba {}", example.name))
                                    .size(px(23.))
                                    .rounded_md()
                                    .text_color(rgb(MUTED))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(rgb(HOVER)))
                                    .child("×")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.close_tab(position, cx)
                                    })),
                            )
                    }),
            )
    }

    fn request_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sending = matches!(self.draft().response, ResponseState::Sending(_));
        let example = &EXAMPLES[self.active];
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("API de demonstração")
                    .child("›")
                    .child(example.group)
                    .child("›")
                    .child(
                        div()
                            .text_color(rgb(TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(example.name),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p_1()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(PANEL))
                    .child(
                        div()
                            .relative()
                            .child(
                                control("method", format!("{}   ▾", self.draft().method), false)
                                    .min_w(px(91.))
                                    .font_family("monospace")
                                    .text_color(rgb(method_color(self.draft().method)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_methods = !this.show_methods;
                                        cx.notify();
                                    })),
                            )
                            .when(self.show_methods, |select| {
                                select.child(deferred(
                                    div()
                                        .absolute()
                                        .top(px(41.))
                                        .left_0()
                                        .w(px(102.))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .p_1()
                                        .rounded_md()
                                        .bg(rgb(PANEL))
                                        .border_1()
                                        .border_color(rgb(BORDER))
                                        .shadow_lg()
                                        .children(demo::METHODS.into_iter().enumerate().map(
                                            |(index, method)| {
                                                control(("method-option", index), method, false)
                                                    .font_family("monospace")
                                                    .text_color(rgb(method_color(method)))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.draft_mut().method = method;
                                                        this.show_methods = false;
                                                        cx.notify();
                                                    }))
                                            },
                                        )),
                                ))
                            }),
                    )
                    .child(
                        field().min_w_0().flex_1().child(
                            Input::new(&self.draft().url)
                                .appearance(false)
                                .font_family("monospace"),
                        ),
                    )
                    .child(
                        control(
                            "send",
                            if sending { "Cancelar" } else { "Enviar  →" },
                            !sending,
                        )
                        .min_w(px(105.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if sending {
                                this.cancel(cx);
                            } else {
                                this.send(cx);
                            }
                        })),
                    ),
            )
    }

    fn pair_editor_mut(&mut self) -> &mut PairEditor {
        let draft = self.draft_mut();
        match draft.request_tab {
            RequestTab::Params => &mut draft.parameters,
            RequestTab::Headers => &mut draft.headers,
            _ => unreachable!("edição de pares só está disponível em parâmetros e cabeçalhos"),
        }
    }

    fn request_panel(&self, cx: &mut Context<Self>) -> Div {
        let draft = self.draft();
        let strip = tabs().children(RequestTab::ALL.into_iter().enumerate().map(|(index, tab)| {
            tab_button(
                ("request-tab", index),
                tab.title(),
                draft.request_tab == tab,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.draft_mut().request_tab = tab;
                cx.notify();
            }))
        }));
        let content = match draft.request_tab {
            RequestTab::Params => draft.parameters.render("Parâmetros da URL", cx),
            RequestTab::Headers => draft.headers.render("Cabeçalhos da requisição", cx),
            RequestTab::Auth => div()
                .flex()
                .flex_col()
                .gap_2()
                .max_w(px(420.))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Bearer Token"),
                )
                .child(field().child(Input::new(&draft.token).appearance(false)))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Use demo-token em Consultar conta para receber 200."),
                ),
            RequestTab::Body => div().child(
                field().child(
                    Textarea::new(&draft.body)
                        .appearance(false)
                        .font_family("monospace"),
                ),
            ),
        };
        panel().child(strip).child(
            div()
                .id("request-editor")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .child(content),
        )
    }

    fn response_panel(&self, cx: &mut Context<Self>) -> Div {
        let mut heading = panel_heading("Resposta").child(div().flex_1());
        if let ResponseState::Complete(exchange) = &self.draft().response {
            let success = exchange.status < 400;
            heading = heading
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(rgb(if success { 0xdff2ea } else { 0xf9e6ed }))
                        .text_color(rgb(if success { MINT } else { RED }))
                        .child(exchange.status_text),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("{} ms", exchange.duration_ms)),
                );
        }
        if matches!(self.draft().response, ResponseState::Complete(_)) {
            heading = heading.child(
                control(
                    "copy",
                    if self.copied { "Copiado" } else { "Copiar" },
                    false,
                )
                .h(px(29.))
                .px_2()
                .text_xs()
                .on_click(cx.listener(|this, _, _, cx| this.copy_response(cx))),
            );
        }

        panel()
            .child(heading)
            .child(
                tabs().children(ResponseTab::ALL.into_iter().enumerate().map(|(i, tab)| {
                    tab_button(
                        ("response-tab", i),
                        tab.title(),
                        self.draft().response_tab == tab,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft_mut().response_tab = tab;
                        this.copied = false;
                        cx.notify();
                    }))
                })),
            )
            .child(match &self.draft().response {
                ResponseState::Complete(exchange)
                    if self.draft().response_tab == ResponseTab::Headers =>
                {
                    div()
                        .id("response-headers")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_3()
                        .child(pair_table(&exchange.headers_text(), ':'))
                        .into_any_element()
                }
                ResponseState::Complete(exchange) => {
                    let text = &exchange.body;
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .p_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .pb_2()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("JSON")
                                .child(format!("{} bytes", text.len())),
                        )
                        .child(
                            field()
                                .id("response-code")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_3()
                                .font_family("monospace")
                                .text_sm()
                                .line_height(px(22.))
                                .children(text.lines().enumerate().map(|(index, line)| {
                                    div()
                                        .flex()
                                        .gap_3()
                                        .child(
                                            div()
                                                .w(px(21.))
                                                .flex_none()
                                                .text_color(rgb(0x726682))
                                                .child((index + 1).to_string()),
                                        )
                                        .child(code_line(line))
                                })),
                        )
                        .into_any_element()
                }
                ResponseState::Idle => {
                    empty_response("Aguardando envio", "Clique em Enviar para ver o resultado.")
                        .into_any_element()
                }
                ResponseState::Sending(_) => {
                    empty_response("Enviando…", "Você pode cancelar pelo botão ao lado da URL.")
                        .into_any_element()
                }
                ResponseState::Cancelled => empty_response(
                    "Envio cancelado",
                    "A requisição pode ser enviada novamente.",
                )
                .into_any_element(),
                ResponseState::Error(message) => {
                    empty_response("Falha no envio", message).into_any_element()
                }
            })
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = window.viewport_size().width;
        let inspector_visible = self.show_inspector && width >= px(1050.);
        let side_by_side = self.side_by_side
            && width
                > px(760.
                    + if self.show_collections { 240. } else { 0. }
                    + if inspector_visible { 232. } else { 0. });
        let panels = if side_by_side {
            h_resizable("horizontal")
                .child(
                    resizable_panel()
                        .size_range(px(330.)..px(2400.))
                        .pr_2()
                        .child(self.request_panel(cx)),
                )
                .child(
                    resizable_panel()
                        .size_range(px(348.)..px(2400.))
                        .pl_2()
                        .child(self.response_panel(cx)),
                )
                .into_any_element()
        } else {
            v_resizable("vertical")
                .child(
                    resizable_panel()
                        .size(px(258.))
                        .size_range(px(135.)..px(1600.))
                        .pb_1()
                        .child(self.request_panel(cx)),
                )
                .child(
                    resizable_panel()
                        .size((window.viewport_size().height - px(438.)).max(px(225.)))
                        .size_range(px(180.)..px(1600.))
                        .pt_1()
                        .child(self.response_panel(cx)),
                )
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .text_base()
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(self.show_collections, |row| row.child(self.sidebar(cx)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.open_requests(cx))
                            .child(if self.open_tabs.is_empty() {
                                empty_response(
                                    "Nenhuma aba aberta",
                                    "Escolha uma requisição na coleção para começar.",
                                )
                                .into_any_element()
                            } else {
                                div()
                                    .id("workbench")
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .gap_3()
                                    .p_3()
                                    .child(self.request_bar(cx))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_h(px(if side_by_side { 288. } else { 325. }))
                                            .flex()
                                            .flex_col()
                                            .child(panels),
                                    )
                                    .into_any_element()
                            }),
                    )
                    .when(inspector_visible, |workbench| {
                        workbench.child(self.inspector())
                    }),
            )
            .child(self.footer(cx))
    }
}

fn field() -> Div {
    div()
        .rounded_md()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(FIELD))
}

fn tree_button(id: impl Into<ElementId>, expanded: bool, label: &'static str) -> Button {
    Button::new(id)
        .accessibility_label(format!(
            "{} {label}",
            if expanded { "Recolher" } else { "Expandir" }
        ))
        .justify_start()
        .gap_2()
        .h(px(30.))
        .px_1()
        .rounded_md()
        .text_sm()
        .cursor_pointer()
        .hover(|style| style.bg(rgb(HOVER)))
        .child(
            div()
                .w(px(12.))
                .text_color(rgb(MUTED))
                .child(if expanded { "▾" } else { "▸" }),
        )
        .child(label)
}

fn method_label(method: &'static str) -> Div {
    div()
        .w(px(39.))
        .flex_none()
        .text_xs()
        .font_family("monospace")
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(method_color(method)))
        .child(method)
}

fn pair_table(text: &str, separator: char) -> Div {
    let rows = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>();
    let row = |key: SharedString, value: SharedString, heading: bool| {
        div()
            .flex()
            .border_b_1()
            .border_color(rgb(BORDER))
            .text_sm()
            .when(heading, |row| {
                row.bg(rgb(SIDEBAR))
                    .text_color(rgb(MUTED))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .child(
                div()
                    .w_1_2()
                    .min_w_0()
                    .border_r_1()
                    .border_color(rgb(BORDER))
                    .px_3()
                    .py_2()
                    .truncate()
                    .child(key),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_3()
                    .py_2()
                    .truncate()
                    .child(value),
            )
    };
    field()
        .overflow_hidden()
        .child(row("Chave".into(), "Valor".into(), true))
        .when(rows.is_empty(), |table| {
            table.child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("Sem entradas"),
            )
        })
        .children(rows.into_iter().map(|line| {
            let (key, value) = line.split_once(separator).unwrap_or((line, ""));
            row(
                key.trim().to_string().into(),
                value.trim().to_string().into(),
                false,
            )
        }))
}

fn control(id: impl Into<ElementId>, label: impl Into<SharedString>, primary: bool) -> Button {
    let label = label.into();
    Button::new(id)
        .accessibility_label(label.clone())
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .cursor_pointer()
        .h(px(36.))
        .px_3()
        .rounded_md()
        .border_1()
        .border_color(rgb(if primary { ACCENT } else { BORDER }))
        .bg(rgb(if primary { ACCENT } else { FIELD }))
        .text_color(rgb(if primary { 0xffffff } else { TEXT }))
        .hover(move |style| style.bg(rgb(if primary { 0x532d99 } else { HOVER })))
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

fn panel() -> Div {
    div()
        .size_full()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .border_t_1()
        .border_color(rgb(BORDER))
        .bg(rgb(PANEL))
}

fn panel_heading(label: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .h(px(36.))
        .px_3()
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

fn tabs() -> Div {
    div()
        .flex()
        .items_center()
        .flex_none()
        .gap_1()
        .px_2()
        .border_b_1()
        .border_color(rgb(BORDER))
}

fn tab_button(id: impl Into<ElementId>, title: &'static str, selected: bool) -> Button {
    Button::new(id)
        .accessibility_label(title)
        .flex()
        .items_center()
        .h(px(36.))
        .px_2()
        .border_b_2()
        .border_color(rgb(if selected { ACCENT } else { PANEL }))
        .text_color(rgb(if selected { TEXT } else { MUTED }))
        .hover(|style| style.bg(rgb(HOVER)))
        .cursor_pointer()
        .text_sm()
        .child(title)
}

fn empty_response(title: &'static str, detail: &'static str) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(
            div()
                .text_sm()
                .text_color(rgb(MUTED))
                .text_center()
                .child(detail),
        )
}

fn code_line(line: &str) -> Div {
    let preserve_space = |text: &str| text.replace(' ', "\u{00a0}");
    let row = div().flex().text_color(rgb(MUTED));
    if let Some((key, value)) = line.split_once(':') {
        let value_color = if value.trim_start().starts_with('"') {
            MINT
        } else {
            ACCENT
        };
        row.child(
            div()
                .text_color(rgb(TEXT))
                .child(format!("{}:", preserve_space(key))),
        )
        .child(
            div()
                .text_color(rgb(value_color))
                .child(preserve_space(value)),
        )
    } else {
        row.child(preserve_space(line))
    }
}

fn method_color(method: &str) -> u32 {
    match method {
        "GET" => MINT,
        "POST" => 0x8b5719,
        "PATCH" | "PUT" => ACCENT,
        _ => RED,
    }
}

fn main() {
    application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Light, None, cx);
        let bounds = Bounds::centered(None, size(px(1320.), px(830.)), cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("myhttp · Protótipo".into()),
                    ..Default::default()
                }),
                app_id: Some("io.github.myhttp.Prototype".into()),
                window_min_size: Some(size(px(690.), px(540.))),
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| Workbench::new(window, cx)),
        )
        .expect("Não foi possível abrir a janela do myhttp.");
        cx.activate(true);
    });
}
