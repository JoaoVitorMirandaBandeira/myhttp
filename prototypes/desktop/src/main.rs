mod body;
mod demo;
mod environments;
mod json_format;
mod live_http;
mod pairs;
mod response;
mod theme;

use std::{borrow::Cow, collections::VecDeque, fmt};

use body::BodyDraft;
use demo::EXAMPLES;
use environments::{Environment, EnvironmentPopup, mask_token, resolve};
use gpui_kit::{
    assets::IconName,
    component::{Icon, status_bar::StatusBar},
};
use gpui_kit::{
    base::Button,
    component::{
        IndexPath, TITLE_BAR_HEIGHT, TitleBar,
        input::{Escape as InputEscape, Input, InputEvent, InputState},
        resizable::{ResizableState, h_resizable, resizable_panel, v_resizable},
        select::{Select, SelectEvent, SelectItem, SelectState},
        tooltip::Tooltip,
        window_paddings,
    },
    prelude::*,
    *,
};
use pairs::{PairEditor, PairKind};
use response::{HistoryEntry, ResponseState, ResponseTab, ResponseView};

use theme::*;

actions!(
    workspace,
    [DismissPopup, FocusNextControl, FocusPreviousControl]
);

const NARROW_WIDTH: f32 = 1180.;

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
            Self::Params => "Params",
            Self::Auth => "Autorização",
            Self::Headers => "Cabeçalhos",
            Self::Body => "Corpo",
        }
    }
}

type Choice = Vec<&'static str>;
type ChoiceState = Entity<SelectState<Choice>>;

fn choice(
    options: &[&'static str],
    selected: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> ChoiceState {
    cx.new(|cx| {
        SelectState::new(
            options.to_vec(),
            Some(IndexPath::default().row(selected)),
            window,
            cx,
        )
    })
}

/// Verbo HTTP validado por `http::Method::from_bytes` e normalizado em maiúsculas,
/// armazenado dinamicamente sem `Box::leak`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpMethod(SharedString);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MethodError {
    Empty,
    InvalidToken(String),
}

impl fmt::Display for MethodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "Informe um verbo HTTP."),
            Self::InvalidToken(raw) if raw.is_empty() => write!(
                f,
                "Verbo HTTP inválido: caracteres de controle não são permitidos."
            ),
            Self::InvalidToken(raw) => write!(
                f,
                "Verbo HTTP inválido (\"{raw}\"): use apenas caracteres de token HTTP, como HEAD, OPTIONS ou PROPFIND."
            ),
        }
    }
}

impl std::error::Error for MethodError {}

impl HttpMethod {
    pub fn parse(raw: &str) -> Result<Self, MethodError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(MethodError::Empty);
        }
        let normalized = trimmed.to_ascii_uppercase();
        http::Method::from_bytes(normalized.as_bytes()).map_err(|_| {
            let clean: String = trimmed
                .chars()
                .filter(|ch| !ch.is_control())
                .take(24)
                .collect();
            MethodError::InvalidToken(clean)
        })?;
        let shared = match normalized.as_str() {
            "GET" => SharedString::new_static("GET"),
            "POST" => SharedString::new_static("POST"),
            "PUT" => SharedString::new_static("PUT"),
            "PATCH" => SharedString::new_static("PATCH"),
            "DELETE" => SharedString::new_static("DELETE"),
            _ => SharedString::from(normalized),
        };
        Ok(Self(shared))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }

    pub fn compact_label(&self) -> &str {
        if self.as_str() == "DELETE" {
            "DEL"
        } else {
            self.as_str()
        }
    }

    pub fn is_preset(&self) -> bool {
        demo::METHODS.contains(&self.as_str())
    }
}

impl fmt::Display for HttpMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Atualiza `current` apenas quando `candidate` é um verbo HTTP válido.
/// Em caso de erro, registra a mensagem em `error_slot` e preserva `current`.
pub fn try_update_method(
    current: &mut HttpMethod,
    error_slot: &mut Option<String>,
    candidate: &str,
) -> Result<bool, MethodError> {
    match HttpMethod::parse(candidate) {
        Ok(next) => {
            let changed = *current != next;
            *current = next;
            *error_slot = None;
            Ok(changed)
        }
        Err(err) => {
            *error_slot = Some(err.to_string());
            Err(err)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MethodChoice {
    Verb(HttpMethod),
    Custom,
}

impl SelectItem for MethodChoice {
    type Value = MethodChoice;

    fn value(&self) -> &Self::Value {
        self
    }

    fn title(&self) -> SharedString {
        match self {
            Self::Verb(method) => method.0.clone(),
            Self::Custom => "Personalizado…".into(),
        }
    }
}

type MethodSelectState = Entity<SelectState<Vec<MethodChoice>>>;

fn method_choices(current: &HttpMethod) -> (Vec<MethodChoice>, IndexPath) {
    let mut items: Vec<MethodChoice> = demo::METHODS
        .into_iter()
        .map(|m| MethodChoice::Verb(HttpMethod(SharedString::new_static(m))))
        .collect();
    let target = MethodChoice::Verb(current.clone());
    let row = if let Some(pos) = items.iter().position(|item| *item == target) {
        pos
    } else {
        let pos = items.len();
        items.push(target);
        pos
    };
    items.push(MethodChoice::Custom);
    (items, IndexPath::default().row(row))
}

const AUTH_TYPES: [&str; 2] = ["Sem autenticação", "Bearer token"];

struct Draft {
    name: Entity<InputState>,
    folder: Option<&'static str>,
    dirty: bool,
    _name_subscription: Subscription,
    method: HttpMethod,
    method_select: MethodSelectState,
    custom_method_input: Entity<InputState>,
    editing_custom_method: bool,
    method_error: Option<String>,
    auth_select: ChoiceState,
    bearer: bool,
    _edit_subscriptions: Vec<Subscription>,
    url: Entity<InputState>,
    parameters: PairEditor,
    token: Entity<InputState>,
    headers: PairEditor,
    body: BodyDraft,
    request_tab: RequestTab,
    response_tab: ResponseTab,
    response_view: ResponseView,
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
                .placeholder("Digite a URL")
                .default_value(example.map_or("{{baseUrl}}/", |e| e.url))
        });
        let url_subscription = cx.subscribe_in(
            &url,
            window,
            move |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let url = input.read(cx).value();
                    this.drafts[index].parameters.read_url(&url, window, cx);
                    this.drafts[index].dirty = true;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if this.active == Some(TabKey::Request(index)) => {
                    this.send(cx)
                }
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                _ => {}
            },
        );
        let method = HttpMethod::parse(example.map_or("GET", |e| e.method))
            .expect("método inicial de exemplo válido");
        let (choices, selected_method) = method_choices(&method);
        let method_select =
            cx.new(|cx| SelectState::new(choices, Some(selected_method), window, cx));
        let custom_method_input = cx.new(|cx| InputState::new(window, cx).placeholder("Ex.: HEAD"));
        let auth_select = choice(&AUTH_TYPES, usize::from(example.is_some()), window, cx);
        let token = cx.new(|cx| InputState::new(window, cx).default_value("{{token}}"));
        let description = if index == 0 {
            "Inclui limites da conta"
        } else {
            ""
        };
        let parameters = PairEditor::new(
            index,
            PairKind::Params,
            example.map_or("", |e| e.params),
            window,
            cx,
        );
        parameters.set_first_description(description, window, cx);
        let body = BodyDraft::new(index, example.map(|e| e.body), window, cx);
        let edit_subscriptions = vec![
            cx.subscribe_in(
                &method_select,
                window,
                move |this, _, event: &SelectEvent<Vec<MethodChoice>>, window, cx| {
                    if let SelectEvent::Confirm(Some(choice)) = event {
                        match choice {
                            MethodChoice::Verb(selected) => {
                                let changed = this.drafts[index].method != *selected;
                                this.drafts[index].method = selected.clone();
                                this.drafts[index].method_error = None;
                                this.drafts[index].editing_custom_method = false;
                                this.sync_method_select(index, window, cx);
                                if changed {
                                    this.drafts[index].dirty = true;
                                }
                                cx.notify();
                            }
                            MethodChoice::Custom => {
                                this.start_custom_method(index, window, cx);
                            }
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &custom_method_input,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.confirm_custom_method(index, window, cx);
                    }
                    InputEvent::Change if this.drafts[index].method_error.is_some() => {
                        this.drafts[index].method_error = None;
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe(
                &auth_select,
                move |this, _, event: &SelectEvent<Choice>, cx| {
                    if let SelectEvent::Confirm(Some(auth)) = event {
                        this.drafts[index].bearer = *auth == AUTH_TYPES[1];
                        this.drafts[index].dirty = true;
                        cx.notify();
                    }
                },
            ),
            cx.subscribe(&token, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.drafts[index].dirty = true;
                    cx.notify();
                }
            }),
        ];
        Self {
            name,
            folder: example.map(|e| e.group),
            dirty: example.is_none(),
            _name_subscription: name_subscription,
            method,
            method_select,
            custom_method_input,
            editing_custom_method: false,
            method_error: None,
            auth_select,
            bearer: example.is_some(),
            _edit_subscriptions: edit_subscriptions,
            url,
            parameters,
            token,
            headers: PairEditor::new(
                index,
                PairKind::Headers,
                example.map_or("", |e| e.headers),
                window,
                cx,
            ),
            body,
            request_tab: RequestTab::Params,
            response_tab: ResponseTab::Body,
            response_view: ResponseView::Pretty,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum TabKey {
    Request(usize),
    Environment(usize),
}

struct StackedPanel {
    state: Entity<ResizableState>,
    preferred: Option<Pixels>,
    resized: bool,
}

struct Workbench {
    filter: Entity<InputState>,
    drafts: Vec<Draft>,
    open_tabs: Vec<TabKey>,
    active: Option<TabKey>,
    environments: Vec<Environment>,
    active_environment: Option<usize>,
    environment_popup: Option<EnvironmentPopup>,
    section: Section,
    focus: FocusHandle,
    narrow_sidebar: bool,
    collection_open: bool,
    folders_open: [bool; 3],
    side_by_side: bool,
    live_http: bool,
    stacked_panels: [StackedPanel; 4],
    history: VecDeque<HistoryEntry>,
    _filter_subscription: Subscription,
    _shortcut_subscription: Subscription,
}

impl Workbench {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Buscar requisições"));
        let filter_subscription = cx.subscribe_in(
            &filter,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.section = Section::Collections;
                    this.narrow_sidebar = window.viewport_size().width < px(NARROW_WIDTH);
                    cx.notify();
                }
            },
        );

        // Keep workspace shortcuts ahead of the editor's and buttons' local bindings.
        let window_id = window.window_handle().window_id();
        let workbench = cx.weak_entity();
        let shortcuts = cx.intercept_keystrokes(move |event, window, cx| {
            let key = &event.keystroke;
            if window.window_handle().window_id() != window_id
                || key.modifiers
                    != (Modifiers {
                        control: true,
                        ..Modifiers::default()
                    })
            {
                return;
            }
            if matches!(key.key.as_str(), "k" | "enter" | "s" | "n" | "w") {
                let _ = workbench.update(cx, |this, cx| this.shortcut(&key.key, window, cx));
                cx.stop_propagation();
            }
        });
        Self {
            filter,
            drafts: (0..EXAMPLES.len())
                .map(|index| Draft::new(index, window, cx))
                .collect(),
            open_tabs: vec![TabKey::Request(0), TabKey::Request(1)],
            active: Some(TabKey::Request(0)),
            environments: Environment::examples(window, cx),
            active_environment: Some(0),
            environment_popup: None,
            section: Section::Collections,
            focus: cx.focus_handle(),
            narrow_sidebar: false,
            collection_open: true,
            folders_open: [true; 3],
            side_by_side: false,
            live_http: false,
            stacked_panels: std::array::from_fn(|_| StackedPanel {
                state: cx.new(|_| ResizableState::default()),
                preferred: None,
                resized: false,
            }),
            history: VecDeque::new(),
            _filter_subscription: filter_subscription,
            _shortcut_subscription: shortcuts,
        }
    }

    fn shortcut(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            "k" => self.filter.read(cx).focus_handle(cx).focus(window, cx),
            "enter" => {
                if self
                    .current_request()
                    .is_some_and(|id| matches!(self.drafts[id].response, ResponseState::Sending(_)))
                {
                    self.cancel(cx);
                } else {
                    self.send(cx);
                }
            }
            "s" => self.save_request(cx),
            "n" => self.new_request(false, window, cx),
            "w" => {
                if let Some(index) = self
                    .open_tabs
                    .iter()
                    .position(|key| Some(*key) == self.active)
                {
                    self.close_tab(index, cx);
                }
            }
            _ => {}
        }
    }

    fn current_request(&self) -> Option<usize> {
        match self.active {
            Some(TabKey::Request(id)) => Some(id),
            _ => None,
        }
    }

    fn draft(&self) -> &Draft {
        &self.drafts[self.current_request().expect("aba de requisição")]
    }

    fn draft_mut(&mut self) -> &mut Draft {
        let id = self.current_request().expect("aba de requisição");
        &mut self.drafts[id]
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.open_tab(TabKey::Request(index), cx);
    }

    fn open_tab(&mut self, key: TabKey, cx: &mut Context<Self>) {
        if !self.open_tabs.contains(&key) {
            self.open_tabs.push(key);
        }
        if self.active != Some(key)
            && let Some(id) = self.current_request()
        {
            self.discard_custom_method(id);
        }
        self.active = Some(key);
        self.narrow_sidebar = false;
        self.environment_popup = None;
        cx.notify();
    }

    fn close_tab(&mut self, position: usize, cx: &mut Context<Self>) {
        let closed = self.open_tabs.remove(position);
        if let TabKey::Request(id) = closed {
            self.discard_custom_method(id);
            if matches!(self.drafts[id].response, ResponseState::Sending(_)) {
                self.drafts[id].response = ResponseState::Cancelled;
            }
        }
        if self.active == Some(closed) {
            self.active = self
                .open_tabs
                .get(position)
                .or_else(|| self.open_tabs.last())
                .copied();
        }
        cx.notify();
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
        let name = self.drafts[index].name.clone();
        window.on_next_frame(move |window, cx| {
            name.read(cx).focus_handle(cx).focus(window, cx);
        });
    }

    fn toolbar(&self, cx: &Context<Self>) -> Div {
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
                                .aria_label("Filtrar requisições"),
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
            .child(
                div()
                    .w(px(300.))
                    .min_w(px(150.))
                    .flex()
                    .justify_end()
                    .child(
                        control(
                            "toggle-http-mode",
                            if self.live_http {
                                "Modo: HTTP real"
                            } else {
                                "Modo: simulação"
                            },
                            false,
                        )
                        .h(px(29.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_http = !this.live_http;
                            cx.notify();
                        })),
                    ),
            )
    }

    fn footer(&self, narrow: bool, side_by_side: bool, cx: &Context<Self>) -> impl IntoElement {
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
                    .disabled(narrow)
                    .accessibility_label(if narrow {
                        "Empilhado em janela estreita"
                    } else if side_by_side {
                        "Empilhado"
                    } else {
                        "Lado a lado"
                    })
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(rgb(TEXT_SECONDARY))
                    .child(if narrow || side_by_side { "⊟" } else { "⊞" })
                    .child(if narrow || side_by_side {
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

    fn rail(&self, narrow: bool, cx: &Context<Self>) -> Div {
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
                    (Section::History, IconName::Clock),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (section, icon))| {
                    let active = section == self.section;
                    action(("section", i))
                        .accessibility_label(section.title())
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
                            if narrow {
                                this.narrow_sidebar =
                                    this.section != section || !this.narrow_sidebar;
                            }
                            this.section = section;
                            cx.notify();
                        }))
                }),
            )
    }

    fn sidebar(&self, cx: &Context<Self>) -> Div {
        let content = match self.section {
            Section::Collections => self.collection_tree(cx),
            Section::Environments => self.environment_list(cx),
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
                    .when(self.section != Section::History, |heading| {
                        let collections = self.section == Section::Collections;
                        heading.child(
                            action("add-sidebar")
                                .size(px(28.))
                                .text_size(px(18.))
                                .child("+")
                                .accessibility_label(if collections {
                                    "Nova requisição na coleção"
                                } else {
                                    "Novo ambiente"
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if collections {
                                        this.new_request(true, window, cx);
                                    } else {
                                        this.new_environment(window, cx);
                                    }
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
                                            let selected = self.active == Some(TabKey::Request(id));
                                            action(("request", id))
                                                .accessibility_label(draft.name.read(cx).value())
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
                                                .child(method_label(&draft.method))
                                                .child(
                                                    div()
                                                        .flex_1()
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
                    .tab_group()
                    .children(self.open_tabs.iter().enumerate().map(|(position, &key)| {
                        let (name, method, dirty) = match key {
                            TabKey::Request(id) => {
                                let draft = &self.drafts[id];
                                (
                                    draft.name.read(cx).value(),
                                    method_label(&draft.method)
                                        .min_w_0()
                                        .w_auto()
                                        .max_w(px(64.)),
                                    draft.dirty,
                                )
                            }
                            TabKey::Environment(id) => (
                                self.environments[id].label(cx),
                                div()
                                    .font_family(MONO)
                                    .text_size(px(10.))
                                    .text_color(rgb(TEXT_MUTED))
                                    .child("ENV"),
                                false,
                            ),
                        };
                        let active = self.active == Some(key);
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
                            .relative()
                            .when(active, |tab| tab.bg(rgb(BG_APP)))
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(2.))
                                    .when(active, |line| line.bg(rgb(ACCENT))),
                            )
                            .child(
                                action(("open-tab", position))
                                    .accessibility_label(format!("Abrir aba {name}"))
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .justify_start()
                                    .gap_2()
                                    .text_color(rgb(if active { TEXT } else { TEXT_MUTED }))
                                    .child(method)
                                    .child(div().truncate().child(name.clone()))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.open_tab(key, cx)),
                                    ),
                            )
                            .when(dirty, |tab| tab.child(dot(6., ACCENT)))
                            .child(
                                action(("close-tab", position))
                                    .size(px(22.))
                                    .flex_none()
                                    .child("×")
                                    .accessibility_label(format!("Fechar aba {name}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.close_tab(position, cx)
                                    })),
                            )
                    }))
                    .child(
                        action("add-draft")
                            .w(px(40.))
                            .flex_none()
                            .text_size(px(18.))
                            .child("+")
                            .accessibility_label("Nova requisição")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_request(false, window, cx)
                            })),
                    ),
            )
            .child(div().flex_1())
            .child(self.environment_controls(cx))
    }

    fn sync_method_select(&self, index: usize, window: &mut Window, cx: &mut App) {
        let (items, selected) = method_choices(&self.drafts[index].method);
        self.drafts[index].method_select.update(cx, |select, cx| {
            select.set_items(items, window, cx);
            select.set_selected_index(Some(selected), window, cx);
        });
    }

    fn start_custom_method(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_method_select(index, window, cx);
        let draft = &mut self.drafts[index];
        draft.editing_custom_method = true;
        draft.method_error = None;
        let initial = if draft.method.is_preset() {
            String::new()
        } else {
            draft.method.as_str().to_owned()
        };
        let input = draft.custom_method_input.clone();
        input.update(cx, |state, cx| {
            state.set_value(initial.clone(), window, cx);
            if !initial.is_empty() {
                state.select_all(window, cx);
            }
        });
        window.on_next_frame(move |window, cx| {
            input.read(cx).focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    fn cancel_custom_method(
        &mut self,
        index: usize,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.discard_custom_method(index);
        let select = self.drafts[index].method_select.clone();
        if restore_focus {
            window.on_next_frame(move |window, cx| {
                select.update(cx, |state, cx| state.focus(window, cx));
            });
        }
        cx.notify();
    }

    fn discard_custom_method(&mut self, index: usize) {
        let draft = &mut self.drafts[index];
        draft.editing_custom_method = false;
        draft.method_error = None;
    }

    fn confirm_custom_method(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.drafts[index].editing_custom_method {
            return;
        }
        let candidate = self.drafts[index].custom_method_input.read(cx).value();
        let draft = &mut self.drafts[index];
        if let Ok(changed) =
            try_update_method(&mut draft.method, &mut draft.method_error, &candidate)
        {
            if changed {
                draft.dirty = true;
            }
            draft.editing_custom_method = false;
            let select = draft.method_select.clone();
            self.sync_method_select(index, window, cx);
            window.on_next_frame(move |window, cx| {
                select.update(cx, |state, cx| state.focus(window, cx));
            });
        }
        cx.notify();
    }

    fn save_request(&mut self, cx: &mut Context<Self>) {
        if self.current_request().is_none() {
            return;
        }
        let draft = self.draft_mut();
        if draft.folder.is_none() {
            draft.folder = Some("Sem pasta");
            self.collection_open = true;
            self.folders_open[2] = true;
        }
        self.draft_mut().dirty = false;
        cx.notify();
    }

    fn request_bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let request_id = self.current_request().expect("aba de requisição");
        let draft = &self.drafts[request_id];
        let method_width = if draft.editing_custom_method {
            190.
        } else {
            let extra_chars = draft.method.as_str().len().saturating_sub(6) as f32;
            (104. + extra_chars * 8.).min(176.)
        };
        let sending = matches!(draft.response, ResponseState::Sending(_));
        let url = draft.url.read(cx).value();
        let resolved = resolve(&url, &self.variables(cx));
        let url_tip = resolve(&url, &self.preview_variables(cx)).text;
        let missing = resolved.missing;
        let styled_url = !resolved.references.is_empty()
            && !draft.url.read(cx).focus_handle(cx).is_focused(window);
        let mut end = 0;
        let mut segments = Vec::new();
        for (range, exists) in resolved.references {
            if range.start > end {
                segments.push(div().flex_none().child(url[end..range.start].to_owned()));
            }
            segments.push(
                div()
                    .flex_none()
                    .rounded(px(3.))
                    .bg(rgb(if exists { BG_SELECTED } else { DANGER_BG }))
                    .text_color(rgb(if exists { ACCENT_TEXT } else { DANGER }))
                    .child(url[range.clone()].to_owned()),
            );
            end = range.end;
        }
        if end < url.len() {
            segments.push(div().flex_none().child(url[end..].to_owned()));
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(48.))
                    .px_5()
                    .child(div().flex_none().text_color(rgb(TEXT_MUTED)).child(
                        draft.folder.map_or_else(
                            || "Rascunho".to_owned(),
                            |folder| format!("Demo API / {folder}"),
                        ),
                    ))
                    .child(div().text_color(rgb(TEXT_SUBTLE)).child("/"))
                    .child(
                        div().w(px(280.)).min_w_0().child(
                            Input::new(&draft.name)
                                .appearance(false)
                                .aria_label("Nome da requisição")
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD),
                        ),
                    )
                    .child(div().flex_1())
                    .child(
                        action("save-request")
                            .accessibility_label(if draft.dirty { "Salvar" } else { "Salvo" })
                            .h(px(30.))
                            .px(px(14.))
                            .gap(px(6.))
                            .flex_none()
                            .border_1()
                            .border_color(rgb(BORDER_STRONG))
                            .text_color(rgb(if draft.dirty { TEXT } else { TEXT_MUTED }))
                            .child(Icon::new(IconName::Save).size(px(14.)))
                            .child(if draft.dirty { "Salvar" } else { "Salvo" })
                            .on_click(cx.listener(|this, _, _, cx| this.save_request(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .px_5()
                    .pb_3()
                    .flex_none()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(40.))
                            .flex_1()
                            .min_w_0()
                            .rounded(px(8.))
                            .bg(rgb(BG_FIELD))
                            .border_1()
                            .border_color(rgb(BORDER_STRONG))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .w(px(method_width))
                                    .h_full()
                                    .flex_none()
                                    .px_2()
                                    .border_r_1()
                                    .border_color(rgb(BORDER_STRONG))
                                    .when(draft.editing_custom_method, |slot| {
                                        slot.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .w_full()
                                                .gap_1()
                                                .on_action(cx.listener(
                                                    move |this, _: &InputEscape, window, cx| {
                                                        this.cancel_custom_method(
                                                            request_id, true, window, cx,
                                                        );
                                                    },
                                                ))
                                                .child(
                                                    div().flex_1().min_w_0().child(
                                                        Input::new(&draft.custom_method_input)
                                                            .appearance(false)
                                                            .font_family(MONO)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .aria_label("Verbo HTTP personalizado")
                                                            .w_full(),
                                                    ),
                                                )
                                                .child(
                                                    action("confirm-custom-method")
                                                        .size(px(22.))
                                                        .flex_none()
                                                        .child("✓")
                                                        .accessibility_label(
                                                            "Confirmar verbo personalizado",
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.confirm_custom_method(
                                                                    request_id, window, cx,
                                                                );
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    action("cancel-custom-method")
                                                        .size(px(22.))
                                                        .flex_none()
                                                        .child("×")
                                                        .accessibility_label(
                                                            "Cancelar verbo personalizado",
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.cancel_custom_method(
                                                                    request_id, true, window, cx,
                                                                );
                                                            },
                                                        )),
                                                ),
                                        )
                                    })
                                    .when(!draft.editing_custom_method, |slot| {
                                        slot.child(
                                            Select::new(&draft.method_select)
                                                .appearance(false)
                                                .w_full()
                                                .menu_width(px(176.))
                                                .accessibility_label("Método")
                                                .font_family(MONO)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(method_color(
                                                    draft.method.as_str(),
                                                ))),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("request-url")
                                    .min_w_0()
                                    .flex_1()
                                    .px_3()
                                    .relative()
                                    .overflow_hidden()
                                    .font_family(MONO)
                                    .when(styled_url, |url| {
                                        url.child(
                                            div()
                                                .absolute()
                                                .top_0()
                                                .bottom_0()
                                                .left_3()
                                                .flex()
                                                .items_center()
                                                .children(segments),
                                        )
                                    })
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(url_tip.clone()).build(window, cx)
                                    })
                                    .child(
                                        Input::new(&draft.url)
                                            .appearance(false)
                                            .font_family(MONO)
                                            .aria_label("URL")
                                            .when(styled_url, |input| {
                                                input.text_color(transparent_black())
                                            })
                                            .w_full(),
                                    ),
                            ),
                    )
                    .child(
                        action("send")
                            .accessibility_label(if sending { "Cancelar" } else { "Enviar" })
                            .h(px(40.))
                            .min_w(px(112.))
                            .flex_none()
                            .rounded(px(8.))
                            .bg(rgb(if sending { BG_SEGMENT_ON } else { ACCENT }))
                            .text_color(rgb(if sending { TEXT } else { ON_ACCENT }))
                            .hover(move |style| {
                                style.bg(rgb(if sending { BG_RAISED } else { ACCENT_TEXT }))
                            })
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if sending { "Cancelar" } else { "Enviar" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if matches!(this.draft().response, ResponseState::Sending(_)) {
                                    this.cancel(cx);
                                } else {
                                    this.send(cx);
                                }
                            })),
                    ),
            )
            .when_some(draft.method_error.clone(), |bar, error| {
                bar.child(
                    div()
                        .id("method-error")
                        .role(Role::Status)
                        .aria_label(error.clone())
                        .mx_5()
                        .mb(px(10.))
                        .text_size(px(12.))
                        .text_color(rgb(DANGER))
                        .child(error),
                )
            })
            .when(!missing.is_empty(), |bar| {
                bar.child(
                    div()
                        .mx_5()
                        .mb(px(10.))
                        .text_size(px(12.))
                        .text_color(rgb(DANGER))
                        .child(format!(
                            "Não definida em \"{}\": {}",
                            self.environment_name(cx),
                            missing.join(", ")
                        )),
                )
            })
    }

    fn pair_editor(&self, id: usize, kind: PairKind) -> &PairEditor {
        let draft = &self.drafts[id];
        match kind {
            PairKind::Params => &draft.parameters,
            PairKind::Headers => &draft.headers,
            PairKind::FormData => &draft.body.form,
            PairKind::UrlEncoded => &draft.body.urlencoded,
        }
    }

    fn pair_editor_mut(&mut self, id: usize, kind: PairKind) -> &mut PairEditor {
        let draft = &mut self.drafts[id];
        match kind {
            PairKind::Params => &mut draft.parameters,
            PairKind::Headers => &mut draft.headers,
            PairKind::FormData => &mut draft.body.form,
            PairKind::UrlEncoded => &mut draft.body.urlencoded,
        }
    }

    fn pairs_changed(
        &mut self,
        id: usize,
        kind: PairKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drafts[id].dirty = true;
        if kind == PairKind::Params
            && let Some(query) = self.pair_editor(id, kind).url_query(cx)
        {
            let url = &self.drafts[id].url;
            let current = url.read(cx).value();
            let base = current.split('?').next().unwrap_or_default();
            let next = if query.is_empty() {
                base.to_owned()
            } else {
                format!("{base}?{query}")
            };
            if next != current.as_str() {
                url.update(cx, |input, cx| input.set_value(next, window, cx));
            }
        }
        cx.notify();
    }

    fn authorization(&self, cx: &Context<Self>) -> Div {
        let draft = self.draft();
        let token = draft.token.read(cx).value();
        let resolved = resolve(&token, &self.variables(cx));
        let preview = if token.is_empty() {
            "Informe um token".to_owned()
        } else if !resolved.missing.is_empty() {
            format!(
                "Não resolvido: {} não existe no ambiente ativo",
                resolved.missing.join(", ")
            )
        } else {
            format!("Resolve para: Bearer {}", mask_token(&resolved.text))
        };

        div()
            .flex()
            .gap_6()
            .max_w(px(760.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .w(px(200.))
                    .flex_none()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Tipo")
                    .child(
                        Select::new(&draft.auth_select)
                            .w_full()
                            .h(px(34.))
                            .accessibility_label("Tipo")
                            .bg(rgb(BG_RAISED)),
                    ),
            )
            .when(draft.bearer, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Token")
                        .child(
                            field().px_2().bg(rgb(BG_RAISED)).child(
                                Input::new(&draft.token)
                                    .appearance(false)
                                    .font_family(MONO)
                                    .aria_label("Token"),
                            ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(if resolved.missing.is_empty() {
                                    TEXT_MUTED
                                } else {
                                    DANGER
                                }))
                                .child(preview),
                        ),
                )
            })
            .when(!draft.bearer, |row| {
                row.child(
                    div()
                        .pt(px(22.))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Esta requisição será enviada sem cabeçalho Authorization."),
                )
            })
    }

    fn request_panel(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let draft = self.draft();
        let strip = tabs()
            .border_t_1()
            .border_color(rgb(BORDER))
            .px_5()
            .gap_5()
            .children(RequestTab::ALL.into_iter().enumerate().map(|(index, tab)| {
                let count = match tab {
                    RequestTab::Params => draft.parameters.count(cx),
                    RequestTab::Headers => draft.headers.count(cx),
                    _ => 0,
                };
                tab_button(
                    ("request-tab", index),
                    tab.title(),
                    draft.request_tab == tab,
                )
                .when(count > 0, |button| {
                    button.child(
                        div()
                            .text_color(rgb(TEXT_SUBTLE))
                            .child(format!(" ({count})")),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.draft_mut().request_tab = tab;
                    cx.notify();
                }))
            }));
        let content = match draft.request_tab {
            RequestTab::Params => draft.parameters.render(window, cx),
            RequestTab::Headers => draft.headers.render(window, cx),
            RequestTab::Auth => self.authorization(cx),
            RequestTab::Body => self.body_editor(window, cx),
        };
        panel().child(strip).child(
            div()
                .id("request-editor")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_5()
                .pt_3()
                .pb_4()
                .child(content),
        )
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let padding = window_paddings(window);
        let viewport = window.viewport_size();
        let width = viewport.width - padding.left - padding.right;
        let narrow = width < px(NARROW_WIDTH);
        let side_by_side = self.side_by_side && !narrow;
        let missing_url = self.current_request().is_some_and(|id| {
            !resolve(&self.drafts[id].url.read(cx).value(), &self.variables(cx))
                .missing
                .is_empty()
        });
        let has_method_error = self
            .current_request()
            .is_some_and(|id| self.drafts[id].method_error.is_some());
        let extra = px(24. * (usize::from(missing_url) + usize::from(has_method_error)) as f32);
        let title_height = if client_decorated {
            TITLE_BAR_HEIGHT
        } else {
            px(0.)
        };
        let height =
            (viewport.height - padding.top - padding.bottom - title_height - px(216.) - extra)
                .max(px(230.));
        let max_request = (height * 0.46).max(px(110.));
        let panels = self.current_request().map(|id| {
            if side_by_side {
                h_resizable("horizontal")
                    .child(
                        resizable_panel()
                            .size_range(px(330.)..px(2400.))
                            .child(self.request_panel(window, cx)),
                    )
                    .child(
                        resizable_panel()
                            .size_range(px(348.)..px(2400.))
                            .child(self.response_panel(cx)),
                    )
                    .into_any_element()
            } else {
                let tab = self.drafts[id].request_tab;
                let desired = match tab {
                    RequestTab::Params => self.drafts[id].parameters.preferred_height(),
                    RequestTab::Headers => self.drafts[id].headers.preferred_height(),
                    RequestTab::Auth => 154.,
                    RequestTab::Body => self.drafts[id].body.preferred_height(),
                };
                let initial = px(desired).min(max_request);
                let panel = &mut self.stacked_panels[tab as usize];
                let state = panel.state.clone();
                if !panel.resized && panel.preferred != Some(initial) {
                    let measured = panel.preferred.replace(initial).is_some();
                    if measured {
                        let state = state.clone();
                        window.defer(cx, move |window, cx| {
                            state
                                .update(cx, |state, cx| state.resize_panel(0, initial, window, cx));
                        });
                    }
                }
                v_resizable(("vertical", tab as usize))
                    .with_state(&state)
                    .on_resize(cx.listener(move |this, _, _, _| {
                        this.stacked_panels[tab as usize].resized = true;
                    }))
                    .child(
                        resizable_panel()
                            .size(initial)
                            .fixed()
                            .size_range(px(80.)..max_request)
                            .child(self.request_panel(window, cx)),
                    )
                    .child(
                        resizable_panel()
                            .size(height - initial)
                            .size_range(px(110.)..Pixels::MAX)
                            .child(self.response_panel(cx)),
                    )
                    .into_any_element()
            }
        });

        div()
            .id("myhttp-workspace")
            .key_context("MyhttpWorkspace")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &DismissPopup, window, cx| {
                if let Some(id) = this.current_request()
                    && this.drafts[id].editing_custom_method
                {
                    this.cancel_custom_method(id, true, window, cx);
                    return;
                }
                this.environment_popup = None;
                this.narrow_sidebar = false;
                cx.notify();
            }))
            .on_action(|_: &FocusNextControl, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPreviousControl, window, cx| window.focus_prev(cx))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG_APP))
            .text_color(rgb(TEXT))
            .text_size(px(BASE_SIZE))
            .when(client_decorated, |workspace| {
                workspace.child(
                    TitleBar::new()
                        .bg(rgb(BG_CHROME))
                        .border_color(rgb(BORDER))
                        .child(div().text_color(rgb(TEXT_SECONDARY)).child("myhttp")),
                )
            })
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .relative()
                    .child(self.rail(narrow, cx))
                    .when(!narrow || self.narrow_sidebar, |row| {
                        row.child(self.sidebar(cx))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.open_requests(cx))
                            .child(match self.active {
                                None => div()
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
                                    .into_any_element(),
                                Some(TabKey::Environment(id)) => {
                                    self.environment_editor(id, window, cx).into_any_element()
                                }
                                Some(TabKey::Request(_)) => div()
                                    .id("workbench")
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .child(self.request_bar(window, cx))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_h(px(220.))
                                            .flex()
                                            .flex_col()
                                            .children(panels),
                                    )
                                    .into_any_element(),
                            }),
                    ),
            )
            .child(self.footer(narrow, side_by_side, cx))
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
        .focus_visible(|style| style.bg(rgb(BG_RAIL_SELECTED)))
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
        .text_size(px(BASE_SIZE))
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

fn method_label(method: &HttpMethod) -> Div {
    div()
        .min_w(px(34.))
        .max_w(px(56.))
        .flex_none()
        .truncate()
        .text_size(px(10.))
        .font_family(MONO)
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(method_color(method.as_str())))
        .child(method.compact_label().to_owned())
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
        .bg(rgb(BG_APP))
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
        .h(px(39.))
        .border_b_2()
        .border_color(if selected {
            rgb(ACCENT).into()
        } else {
            transparent_black()
        })
        .text_color(rgb(if selected { TEXT } else { TEXT_MUTED }))
        .hover(|style| style.bg(rgb(BG_ROW_HOVER)))
        .cursor_pointer()
        .text_size(px(BASE_SIZE))
        .child(title)
}

fn main() {
    application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        theme::apply(cx);
        cx.bind_keys([
            KeyBinding::new("escape", DismissPopup, Some("MyhttpWorkspace")),
            KeyBinding::new("tab", FocusNextControl, Some("MyhttpWorkspace > Input")),
            KeyBinding::new(
                "shift-tab",
                FocusPreviousControl,
                Some("MyhttpWorkspace > Input"),
            ),
        ]);
        let reference = size(px(1440.), px(900.));
        let window_size = cx.primary_display().map_or(reference, |display| {
            let screen = display.bounds().size;
            size(
                reference.width.min(screen.width - px(24.)),
                reference.height.min(screen.height - px(48.)),
            )
        });
        let bounds = Bounds::centered(None, window_size, cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("myhttp".into()),
                    ..TitleBar::title_bar_options()
                }),
                app_id: Some("io.github.myhttp.Prototype".into()),
                window_min_size: Some(size(px(640.), px(440.))),
                window_background: WindowBackgroundAppearance::Transparent,
                ..TitleBar::window_options()
            },
            cx,
            |window, cx| {
                cx.new(|cx| {
                    let view = Workbench::new(window, cx);
                    view.focus.focus(window, cx);
                    view
                })
            },
        )
        .expect("Não foi possível abrir a janela do myhttp.");
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::{HttpMethod, try_update_method};

    #[test]
    fn parses_and_normalizes_preset_and_custom_http_methods() {
        for (input, expected, preset, compact) in [
            ("GET", "GET", true, "GET"),
            ("  post ", "POST", true, "POST"),
            ("pUt", "PUT", true, "PUT"),
            ("patch", "PATCH", true, "PATCH"),
            ("delete", "DELETE", true, "DEL"),
            ("propfind", "PROPFIND", false, "PROPFIND"),
            ("  head\t", "HEAD", false, "HEAD"),
            ("options", "OPTIONS", false, "OPTIONS"),
            ("mkcol", "MKCOL", false, "MKCOL"),
            (
                "version-control",
                "VERSION-CONTROL",
                false,
                "VERSION-CONTROL",
            ),
            ("x-custom_verb", "X-CUSTOM_VERB", false, "X-CUSTOM_VERB"),
        ] {
            let parsed = HttpMethod::parse(input).expect(input);
            assert_eq!(parsed.as_str(), expected);
            assert_eq!(parsed.is_preset(), preset);
            assert_eq!(parsed.compact_label(), compact);
        }
    }

    #[test]
    fn rejects_invalid_http_methods_and_preserves_previous_method() {
        let mut current = HttpMethod::parse("POST").unwrap();
        let mut error = None;

        for invalid in [
            "",
            "   ",
            "GET /",
            "GET\nPOST",
            "G\rET",
            "MÉTODO",
            "GET:80",
            "A\"B",
            "GET?x",
            "(GET)",
            "PROPFIND/1",
        ] {
            let err = try_update_method(&mut current, &mut error, invalid).expect_err(invalid);
            assert_eq!(
                current.as_str(),
                "POST",
                "substituiu método para {invalid:?}"
            );
            let shown = error.as_deref().expect("mensagem de erro ausente");
            assert!(!shown.is_empty());
            assert_eq!(shown, err.to_string());
        }

        // Um verbo válido limpa o erro anterior e só reporta mudança quando o método muda
        assert!(try_update_method(&mut current, &mut error, "propfind").unwrap());
        assert_eq!(current.as_str(), "PROPFIND");
        assert!(error.is_none());

        assert!(!try_update_method(&mut current, &mut error, "  PROPFIND ").unwrap());
        assert_eq!(current.as_str(), "PROPFIND");
        assert!(error.is_none());
    }
}
