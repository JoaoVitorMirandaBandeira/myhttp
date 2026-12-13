mod demo;
mod pairs;
mod theme;

use std::{borrow::Cow, time::Duration};

use demo::{EXAMPLES, Exchange};
use gpui_kit::{
    assets::IconName,
    component::{Icon, status_bar::StatusBar},
};
use gpui_kit::{
    base::Button,
    component::{
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        resizable::{h_resizable, resizable_panel, v_resizable},
    },
    prelude::*,
    *,
};
use pairs::PairEditor;

use theme::*;

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "myhttp.png" {
            Ok(Some(Cow::Borrowed(include_bytes!("../assets/myhttp.png"))))
        } else {
            gpui_kit::assets::AllAssets.load(path)
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::AllAssets.list(prefix)?;
        if "myhttp.png".starts_with(prefix) {
            paths.push("myhttp.png".into());
        }
        Ok(paths)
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
    name: Entity<InputState>,
    folder: Option<&'static str>,
    dirty: bool,
    _name_subscription: Subscription,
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
        let example = EXAMPLES.get(index);
        let name = cx.new(|cx| {
            InputState::new(window, cx).default_value(example.map_or("Nova requisição", |e| e.name))
        });
        let name_subscription = cx.subscribe(&name, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.drafts[index].dirty = true;
                cx.notify();
            }
        });
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://")
                .default_value(example.map_or("{{baseUrl}}/", |e| e.url))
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
            name,
            folder: example.map(|e| e.group),
            dirty: example.is_none(),
            _name_subscription: name_subscription,
            method: example.map_or("GET", |e| e.method),
            url,
            parameters: PairEditor::new('=', example.map_or("", |e| e.params), window, cx),
            token: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Token de demonstração")
            }),
            headers: PairEditor::new(':', example.map_or("", |e| e.headers), window, cx),
            body: textarea(window, cx, "{ }", example.map_or("", |e| e.body)),
            request_tab: RequestTab::Params,
            response_tab: ResponseTab::Body,
            response: ResponseState::Idle,
            _url_subscription: url_subscription,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Collections,
    Environments,
    History,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Collections => "Coleções",
            Self::Environments => "Ambientes",
            Self::History => "Histórico",
        }
    }
}

struct Workbench {
    filter: Entity<InputState>,
    drafts: Vec<Draft>,
    open_tabs: Vec<usize>,
    active: usize,
    show_methods: bool,
    section: Section,
    collection_open: bool,
    folders_open: [bool; 3],
    side_by_side: bool,
    history: Vec<(usize, u16)>,
    copied: bool,
    _filter_subscription: Subscription,
}

impl Workbench {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Buscar requisições"));
        let filter_subscription = cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.section = Section::Collections;
                cx.notify();
            }
        });
        Self {
            filter,
            drafts: (0..EXAMPLES.len())
                .map(|index| Draft::new(index, window, cx))
                .collect(),
            open_tabs: vec![0, 1],
            active: 0,
            show_methods: false,
            section: Section::Collections,
            collection_open: true,
            folders_open: [true; 3],
            side_by_side: false,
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
                self.section = Section::Collections;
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

    fn new_request(&mut self, in_collection: bool, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.drafts.len();
        let mut draft = Draft::new(index, window, cx);
        if in_collection {
            draft.folder = Some("Sem pasta");
            draft.dirty = false;
            self.collection_open = true;
            self.folders_open[2] = true;
        }
        self.drafts.push(draft);
        self.select(index, cx);
    }

    fn toolbar(&self) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .h(px(48.))
            .px_4()
            .flex_none()
            .border_b_1()
            .border_color(rgb(BORDER))
            .bg(rgb(BG_CHROME))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .w(px(300.))
                    .min_w(px(175.))
                    .child(img("myhttp.png").size(px(22.)))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("myhttp"),
                    )
                    .child(div().text_color(rgb(TEXT_SUBTLE)).child("/"))
                    .child(div().text_color(rgb(TEXT_SECONDARY)).child("Meu workspace")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .w(px(420.))
                    .min_w_0()
                    .h(px(32.))
                    .rounded(px(8.))
                    .bg(rgb(BG_INPUT))
                    .border_1()
                    .border_color(rgb(BORDER_INPUT))
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(14.))
                            .text_color(rgb(TEXT_MUTED)),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.filter)
                                .appearance(false)
                                .accessibility_id("Filtrar requisições"),
                        ),
                    )
                    .child(
                        div()
                            .rounded(px(4.))
                            .px(px(6.))
                            .bg(rgb(BORDER))
                            .font_family(MONO)
                            .text_size(px(11.))
                            .text_color(rgb(TEXT_MUTED))
                            .child("Ctrl K"),
                    ),
            )
            .child(div().w(px(300.)).min_w_0())
    }

    fn footer(&self, side_by_side: bool, cx: &Context<Self>) -> impl IntoElement {
        let sending = self
            .drafts
            .iter()
            .any(|draft| matches!(draft.response, ResponseState::Sending(_)));
        let color = if sending { WARNING } else { SUCCESS };
        StatusBar::new()
            .h(px(28.))
            .flex_none()
            .px_3()
            .py_0()
            .bg(rgb(BG_CHROME))
            .border_color(rgb(BORDER))
            .left(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_color(rgb(color))
                    .child(dot(6., color))
                    .child(if sending { "Enviando…" } else { "Pronto" }),
            )
            .right(
                action("layout")
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(rgb(TEXT_SECONDARY))
                    .child(if side_by_side { "⊟" } else { "⊞" })
                    .child(if side_by_side {
                        "Empilhado"
                    } else {
                        "Lado a lado"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.side_by_side = !this.side_by_side;
                        cx.notify();
                    })),
            )
    }

    fn rail(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .pt_2()
            .w(px(72.))
            .flex_none()
            .bg(rgb(BG_CHROME))
            .border_r_1()
            .border_color(rgb(BORDER))
            .children(
                [
                    (Section::Collections, IconName::Folder),
                    (Section::Environments, IconName::List),
                    (Section::History, IconName::History),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (section, icon))| {
                    let active = section == self.section;
                    action(("section", i))
                        .flex_col()
                        .gap_1()
                        .py_2()
                        .w(px(60.))
                        .rounded(px(8.))
                        .text_size(px(11.))
                        .text_color(rgb(if active {
                            ACCENT_TEXT_STRONG
                        } else {
                            TEXT_MUTED
                        }))
                        .when(active, |button| button.bg(rgb(BG_RAIL_SELECTED)))
                        .child(Icon::new(icon).size(px(18.)))
                        .child(section.title())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.section = section;
                            cx.notify();
                        }))
                }),
            )
    }

    fn sidebar(&self, cx: &Context<Self>) -> Div {
        let content = match self.section {
            Section::Collections => self.collection_tree(cx),
            Section::Environments => div(),
            Section::History => self.history_list(cx),
        };
        div()
            .flex()
            .flex_col()
            .w(px(272.))
            .flex_none()
            .min_h_0()
            .bg(rgb(BG_SIDEBAR))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(44.))
                    .flex_none()
                    .pl_4()
                    .pr_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.section.title()),
                    )
                    .when(self.section == Section::Collections, |heading| {
                        heading.child(
                            action("add-collection")
                                .size(px(28.))
                                .text_size(px(18.))
                                .child("+")
                                .accessibility_label("Nova requisição na coleção")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.new_request(true, window, cx)
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(6.))
                    .pb_3()
                    .child(content),
            )
    }

    fn collection_tree(&self, cx: &Context<Self>) -> Div {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        let searching = !filter.is_empty();
        let expanded = self.collection_open || searching;
        let matches = |draft: &Draft| {
            draft.folder.is_some() && draft.name.read(cx).value().to_lowercase().contains(&filter)
        };
        div()
            .flex()
            .flex_col()
            .child(
                tree_button("collection", expanded, "Demo API")
                    .pl_2()
                    .font_weight(FontWeight::MEDIUM)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.collection_open = !this.collection_open;
                        cx.notify();
                    })),
            )
            .when(expanded, |tree| {
                tree.children(
                    ["Contas", "Usuários", "Sem pasta"]
                        .into_iter()
                        .enumerate()
                        .filter_map(|(folder, title)| {
                            let items = self
                                .drafts
                                .iter()
                                .enumerate()
                                .filter(|(_, draft)| draft.folder == Some(title) && matches(draft))
                                .collect::<Vec<_>>();
                            if items.is_empty() {
                                return None;
                            }
                            let open = self.folders_open[folder] || searching;
                            Some(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        tree_button(("folder", folder), open, title)
                                            .pl(px(26.))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.folders_open[folder] =
                                                    !this.folders_open[folder];
                                                cx.notify();
                                            })),
                                    )
                                    .when(open, |list| {
                                        list.children(items.into_iter().map(|(id, draft)| {
                                            let selected =
                                                !self.open_tabs.is_empty() && id == self.active;
                                            action(("request", id))
                                                .justify_start()
                                                .h(px(30.))
                                                .pl(px(44.))
                                                .pr_2()
                                                .gap(px(10.))
                                                .text_color(rgb(if selected {
                                                    TEXT
                                                } else {
                                                    TEXT_SECONDARY
                                                }))
                                                .when(selected, |button| {
                                                    button.bg(rgb(BG_SELECTED))
                                                })
                                                .child(method_label(draft.method))
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(draft.name.read(cx).value()),
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.select(id, cx)
                                                }))
                                        }))
                                    }),
                            )
                        }),
                )
            })
            .when(!self.drafts.iter().any(matches), |tree| {
                tree.child(
                    div()
                        .p_2()
                        .text_color(rgb(TEXT_MUTED))
                        .child("Nenhuma requisição encontrada."),
                )
            })
    }

    fn history_list(&self, cx: &Context<Self>) -> Div {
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
            .children(
                self.history
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(row, (id, status))| {
                        let draft = &self.drafts[id];
                        action(("history-item", row))
                            .justify_start()
                            .gap_2()
                            .px(px(10.))
                            .py_2()
                            .child(method_label(draft.method))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(draft.name.read(cx).value()),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .text_color(rgb(if (200..300).contains(&status) {
                                        SUCCESS
                                    } else {
                                        DANGER
                                    }))
                                    .child(status.to_string()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
                    }),
            )
    }

    fn open_requests(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_stretch()
            .h(px(40.))
            .flex_none()
            .bg(rgb(BG_TABSTRIP))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .id("tabstrip-scroll")
                    .flex()
                    .min_w_0()
                    .overflow_x_scroll()
                    .children(self.open_tabs.iter().enumerate().map(|(position, &id)| {
                        let draft = &self.drafts[id];
                        let active = self.active == id;
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .w(px(190.))
                            .flex_none()
                            .pl_3()
                            .pr(px(6.))
                            .border_r_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(2.))
                                    .when(active, |line| line.bg(rgb(ACCENT))),
                            )
                            .relative()
                            .when(active, |tab| tab.bg(rgb(BG_APP)))
                            .child(
                                action(("open-request", id))
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .justify_start()
                                    .gap_2()
                                    .text_color(rgb(if active { TEXT } else { TEXT_MUTED }))
                                    .child(method_label(draft.method).w_auto())
                                    .child(div().truncate().child(draft.name.read(cx).value()))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.select(id, cx)),
                                    ),
                            )
                            .when(draft.dirty, |tab| tab.child(dot(6., ACCENT)))
                            .child(
                                action(("close-tab", id))
                                    .size(px(22.))
                                    .flex_none()
                                    .child("×")
                                    .accessibility_label("Fechar aba")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.close_tab(position, cx)
                                    })),
                            )
                    })),
            )
            .child(
                action("add-draft")
                    .w(px(40.))
                    .flex_none()
                    .text_size(px(18.))
                    .child("+")
                    .accessibility_label("Nova requisição")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.new_request(false, window, cx)),
                    ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_3()
                    .border_l_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(28.))
                            .min_w(px(150.))
                            .px(px(10.))
                            .rounded(px(6.))
                            .bg(rgb(BG_INPUT))
                            .border_1()
                            .border_color(rgb(BORDER_INPUT))
                            .child(dot(8., TEXT_SUBTLE))
                            .child("Sem ambiente"),
                    ),
            )
    }

    fn request_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sending = matches!(self.draft().response, ResponseState::Sending(_));
        let draft = self.draft();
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
                    .text_color(rgb(TEXT_MUTED))
                    .child(draft.folder.map_or_else(
                        || "Rascunho".to_owned(),
                        |folder| format!("Demo API / {folder}"),
                    ))
                    .child("/")
                    .child(
                        div()
                            .text_color(rgb(TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(draft.name.read(cx).value()),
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
                    .bg(rgb(BG_APP))
                    .child(
                        div()
                            .relative()
                            .child(
                                control("method", format!("{}   ▾", self.draft().method), false)
                                    .min_w(px(91.))
                                    .font_family(MONO)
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
                                        .bg(rgb(BG_APP))
                                        .border_1()
                                        .border_color(rgb(BORDER))
                                        .shadow_lg()
                                        .children(demo::METHODS.into_iter().enumerate().map(
                                            |(index, method)| {
                                                control(("method-option", index), method, false)
                                                    .font_family(MONO)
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
                                .font_family(MONO),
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
                        .text_color(rgb(TEXT_MUTED))
                        .child("Use demo-token em Consultar conta para receber 200."),
                ),
            RequestTab::Body => div().child(
                field().child(
                    Textarea::new(&draft.body)
                        .appearance(false)
                        .font_family(MONO),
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
                        .bg(rgb(if success { SUCCESS_BG } else { DANGER_BG }))
                        .text_color(rgb(if success { SUCCESS } else { DANGER }))
                        .child(exchange.status_text),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(TEXT_MUTED))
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
                                .text_color(rgb(TEXT_MUTED))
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
                                .font_family(MONO)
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
                                                .text_color(rgb(TEXT_SUBTLE))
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
        let side_by_side = self.side_by_side && width >= px(1180.);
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
            .bg(rgb(BG_APP))
            .text_color(rgb(TEXT))
            .text_size(px(BASE_SIZE))
            .child(self.toolbar())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.rail(cx))
                    .child(self.sidebar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.open_requests(cx))
                            .child(if self.open_tabs.is_empty() {
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap_3()
                                    .child(
                                        div().text_size(px(15.)).child("Nenhuma requisição aberta"),
                                    )
                                    .child(div().text_color(rgb(TEXT_MUTED)).child(
                                        "Escolha uma requisição na barra lateral ou crie uma nova.",
                                    ))
                                    .child(control("empty-add", "Nova requisição", true).on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.new_request(false, window, cx)
                                        }),
                                    ))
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
                    ),
            )
            .child(self.footer(side_by_side, cx))
    }
}

fn action(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(rgb(TEXT_MUTED))
        .hover(|style| style.bg(rgb(BG_ROW_HOVER)))
}

fn dot(size: f32, color: u32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .bg(rgb(color))
}

fn field() -> Div {
    div()
        .rounded_md()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(BG_FIELD))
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
        .hover(|style| style.bg(rgb(BG_ROW_HOVER)))
        .child(
            div()
                .w(px(12.))
                .text_color(rgb(TEXT_MUTED))
                .child(if expanded { "▾" } else { "▸" }),
        )
        .child(label)
}

fn method_label(method: &'static str) -> Div {
    div()
        .w(px(34.))
        .flex_none()
        .text_size(px(10.))
        .font_family(MONO)
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(method_color(method)))
        .child(if method == "DELETE" { "DEL" } else { method })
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
                row.bg(rgb(BG_SIDEBAR))
                    .text_color(rgb(TEXT_MUTED))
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
                    .text_color(rgb(TEXT_MUTED))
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
        .bg(rgb(if primary { ACCENT } else { BG_FIELD }))
        .text_color(rgb(if primary { ON_ACCENT } else { TEXT }))
        .hover(move |style| style.bg(rgb(if primary { ACCENT } else { BG_ROW_HOVER })))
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
        .bg(rgb(BG_APP))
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
        .border_color(rgb(if selected { ACCENT } else { BG_APP }))
        .text_color(rgb(if selected { TEXT } else { TEXT_MUTED }))
        .hover(|style| style.bg(rgb(BG_ROW_HOVER)))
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
                .text_color(rgb(TEXT_MUTED))
                .text_center()
                .child(detail),
        )
}

fn code_line(line: &str) -> Div {
    let preserve_space = |text: &str| text.replace(' ', "\u{00a0}");
    let row = div().flex().text_color(rgb(TEXT_MUTED));
    if let Some((key, value)) = line.split_once(':') {
        let value_color = if value.trim_start().starts_with('"') {
            SUCCESS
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

fn main() {
    application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        theme::apply(cx);
        let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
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
