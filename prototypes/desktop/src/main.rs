mod auth;
mod auth_response;
mod body;
mod compare;
mod completion;
mod curl;
mod demo;
mod dialog;
mod environments;
mod event_log;
mod export;
mod history;
mod import;
mod inspection;
mod json_format;
mod live_http;
mod network;
mod network_tab;
mod oauth;
mod oauth_flow;
mod pairs;
mod redaction;
mod response;
mod response_model;
mod response_select;
mod response_stream;
mod response_view;
mod run_model;
mod run_tab;
mod scope_tab;
mod script_results;
mod script_tab;
mod session;
mod store;
mod theme;
mod tree;
mod upload;

use std::{borrow::Cow, collections::HashMap, fmt, sync::Arc};

use auth::AuthInputs;
use body::{BodyDraft, BodyKind};
use completion::VariableTarget;
use dialog::{Dialog, NameTarget};
use environments::{Environment, EnvironmentPopup, pending_message, resolve};
use gpui_kit::{
    assets::IconName,
    component::{Icon, status_bar::StatusBar},
};
use gpui_kit::{
    base::Button,
    component::{
        IndexPath, TITLE_BAR_HEIGHT, TitleBar,
        input::{
            EditorState, Escape as InputEscape, Input, InputEvent, InputState, Paste as InputPaste,
        },
        resizable::{ResizableState, h_resizable, resizable_panel, v_resizable},
        select::{Select, SelectEvent, SelectItem, SelectState},
        tooltip::Tooltip,
        window_paddings,
    },
    prelude::*,
    *,
};
use history::HistoryPanel;
use network::Network;
use network_tab::NetworkPanel;
use pairs::{PairEditor, PairKind};
use response::{ResponseState, ResponseTab, ResponseView};
use run_tab::RunTab;
use scope_tab::ScopeTab;
use session::CloseWarning;
use store::{Active, Form, Store, auth_label};
use tree::TreeState;

use theme::*;

actions!(
    workspace,
    [DismissPopup, FocusNextControl, FocusPreviousControl]
);

const NARROW_WIDTH: f32 = 1180.;
// A barra da requisição cresce de uma linha para duas no modo estreito.
const CHROME_HEIGHT: f32 = 216.;
const NARROW_CHROME_HEIGHT: f32 = 294.;

fn workspace_bindings() -> [KeyBinding; 3] {
    // O contexto do editor tem prioridade para indentar, recuar e fechar painéis internos.
    [
        KeyBinding::new("escape", DismissPopup, Some("MyhttpWorkspace")),
        KeyBinding::new("tab", FocusNextControl, Some("MyhttpWorkspace")),
        KeyBinding::new("shift-tab", FocusPreviousControl, Some("MyhttpWorkspace")),
    ]
}

pub fn save_label(dirty: bool) -> &'static str {
    if dirty {
        "Salvar (Ctrl+S)"
    } else {
        "Salvo (Ctrl+S)"
    }
}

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
    Scripts,
    Preview,
}

impl RequestTab {
    // A ordem é a dos índices de `stacked_panels`; mudar uma muda a outra.
    const ALL: [Self; 6] = [
        Self::Params,
        Self::Auth,
        Self::Headers,
        Self::Body,
        Self::Scripts,
        Self::Preview,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Params => "Params",
            Self::Auth => "Autorização",
            Self::Headers => "Cabeçalhos",
            Self::Body => "Corpo",
            Self::Scripts => "Scripts",
            Self::Preview => "Prévia",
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

/// Confirma o texto do campo de verbo personalizado, se ele estiver aberto. Salvar e enviar
/// passam por aqui: um verbo inválido mantém o campo aberto e impede os dois.
fn commit_method(
    editing: &mut bool,
    current: &mut HttpMethod,
    error_slot: &mut Option<String>,
    candidate: &str,
) -> Result<bool, MethodError> {
    if !*editing {
        return Ok(false);
    }
    let changed = try_update_method(current, error_slot, candidate)?;
    *editing = false;
    Ok(changed)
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

struct Draft {
    name: Entity<InputState>,
    /// Posição (coleção, requisição) no arquivo; ausente até o primeiro salvamento.
    slot: Option<(usize, usize)>,
    /// ID do rascunho desta aba no arquivo.
    draft_id: String,
    /// ID que a requisição ainda não salva terá.
    request_id: String,
    /// Coleção de destino da requisição não salva; sem ela, a primeira.
    collection_id: Option<String>,
    /// Requisição do rascunho recuperado, até salvar ou descartar.
    base: Option<myhttp_core::Request>,
    dirty: bool,
    /// Houve edição; uma requisição nova intocada não vira rascunho.
    edited: bool,
    /// Excluída ou descartada. Continua na lista porque o índice identifica a aba.
    removed: bool,
    /// Por que a edição não está guardada como rascunho.
    draft_notice: Option<String>,
    /// Avisos ou erro da última colagem ou cópia de cURL.
    curl_notice: Vec<String>,
    _name_subscription: Subscription,
    method: HttpMethod,
    method_select: MethodSelectState,
    custom_method_input: Entity<InputState>,
    editing_custom_method: bool,
    method_error: Option<String>,
    auth: AuthInputs,
    _edit_subscriptions: Vec<Subscription>,
    url: Entity<InputState>,
    parameters: PairEditor,
    headers: PairEditor,
    /// Cabeçalhos herdados que esta requisição desativa, como o formulário os leva ao arquivo.
    inherited_off: Vec<String>,
    body: BodyDraft,
    /// Um editor por fase do script. O texto deles é o que `form` leva ao rascunho e ao arquivo.
    script_before: Entity<EditorState>,
    script_after: Entity<EditorState>,
    /// Fase que a aba Scripts mostra.
    script_phase: store::Phase,
    _script_subscriptions: Vec<Subscription>,
    /// Resultado dos scripts do último envio; fica mesmo quando a resposta não chega.
    scripts: store::ScriptRun,
    /// Identifica os textos selecionáveis dos scripts neste envio, como o serial da resposta.
    scripts_serial: u64,
    request_tab: RequestTab,
    response_tab: ResponseTab,
    response_view: ResponseView,
    response: ResponseState,
    _url_subscription: Subscription,
}

impl Draft {
    fn new(
        index: usize,
        slot: Option<(usize, usize)>,
        request: &myhttp_core::Request,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let form = store::form_from_request(request);
        let name = cx.new(|cx| InputState::new(window, cx).default_value(form.name.clone()));
        let name_subscription = cx.subscribe(&name, move |this, name, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let draft = &this.drafts[index];
                // Mostrar o nome gravado pela árvore não é uma edição.
                let saved = draft.slot.is_some_and(|(collection, request)| {
                    this.store.workspace().collections[collection].requests[request].name
                        == name.read(cx).value().as_ref()
                });
                if draft.dirty || !saved {
                    this.touch(index, cx);
                }
                cx.notify();
            }
        });
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Digite a URL")
                .default_value(form.url.clone())
        });
        let url_subscription = cx.subscribe_in(
            &url,
            window,
            move |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let url = input.read(cx).value();
                    this.drafts[index].parameters.read_url(&url, window, cx);
                    this.touch(index, cx);
                    this.completion_variables_changed(index, input, cx);
                }
                InputEvent::PressEnter { .. } if this.active == Some(TabKey::Request(index)) => {
                    this.send(window, cx)
                }
                InputEvent::Blur => {
                    this.completion_blurred(input, cx);
                    cx.notify();
                }
                InputEvent::Focus => cx.notify(),
                _ => {}
            },
        );
        // `form.method` já é um verbo válido; o erro avisa que o arquivo trazia outro.
        let method_error = HttpMethod::parse(&request.method)
            .err()
            .map(|error| format!("{error} O valor do arquivo é mantido se o método não mudar."));
        let method = HttpMethod::parse(&form.method)
            .unwrap_or_else(|_| HttpMethod(SharedString::new_static("GET")));
        let (choices, selected_method) = method_choices(&method);
        let method_select =
            cx.new(|cx| SelectState::new(choices, Some(selected_method), window, cx));
        let custom_method_input = cx.new(|cx| InputState::new(window, cx).placeholder("Ex.: HEAD"));
        let auth = AuthInputs::new(
            TabKey::Request(index),
            form.auth,
            &form.auth_fields(),
            window,
            cx,
        );
        let parameters = PairEditor::new(
            VariableTarget::Request(index),
            PairKind::Params,
            &form.params,
            window,
            cx,
        );
        let body = BodyDraft::new(index, &form, window, cx);
        let script_before =
            script_tab::editor(&form.script_before, script_tab::BEFORE_HINT, window, cx);
        let script_after =
            script_tab::editor(&form.script_after, script_tab::AFTER_HINT, window, cx);
        let script_subscriptions =
            script_tab::subscribe(index, &script_before, &script_after, window, cx);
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
                                    this.touch(index, cx);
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
                    InputEvent::Change => {
                        // Depois de um novo texto, o fechamento volta a avisar.
                        this.close_warning.edited();
                        if this.drafts[index].method_error.take().is_some() {
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            ),
        ];
        Self {
            name,
            slot,
            draft_id: store::new_id(),
            request_id: store::new_id(),
            collection_id: None,
            base: None,
            dirty: slot.is_none(),
            edited: false,
            removed: false,
            draft_notice: None,
            curl_notice: Vec::new(),
            _name_subscription: name_subscription,
            method,
            method_select,
            custom_method_input,
            editing_custom_method: false,
            method_error,
            auth,
            _edit_subscriptions: edit_subscriptions,
            url,
            parameters,
            headers: PairEditor::new(
                VariableTarget::Request(index),
                PairKind::Headers,
                &form.headers,
                window,
                cx,
            ),
            inherited_off: form.inherited_off.clone(),
            body,
            script_before,
            script_after,
            script_phase: store::Phase::Before,
            _script_subscriptions: script_subscriptions,
            scripts: store::ScriptRun::default(),
            scripts_serial: response_view::next_serial(),
            request_tab: RequestTab::Params,
            response_tab: ResponseTab::Body,
            response_view: ResponseView::Pretty,
            response: ResponseState::Idle,
            _url_subscription: url_subscription,
        }
    }

    /// O que está na tela, para comparar com o arquivo e gravar.
    fn form(&self, cx: &App) -> Result<Form, String> {
        let rows = |editor: &PairEditor, place: &str| {
            editor
                .snapshot(cx)
                .ok_or_else(|| format!("Corrija a edição em lote de {place}."))
        };
        let auth = self.auth.fields(cx);
        let (graphql_query, graphql_variables) = self.body.graphql_text(cx);
        Ok(Form {
            name: self.name.read(cx).value().to_string(),
            method: self.method.as_str().to_owned(),
            url: self.url.read(cx).value().to_string(),
            params: rows(&self.parameters, "parâmetros")?,
            headers: rows(&self.headers, "cabeçalhos")?,
            inherited_off: self.inherited_off.clone(),
            body_kind: self.body.kind,
            raw_format: self.body.raw_format,
            raw: self.body.raw.read(cx).value().to_string(),
            graphql_query,
            graphql_variables,
            urlencoded: if self.body.kind == BodyKind::UrlEncoded {
                rows(&self.body.urlencoded, "corpo urlencoded")?
            } else {
                Vec::new()
            },
            file_path: if self.body.kind == BodyKind::Binary {
                self.body.binary_path().to_owned()
            } else {
                String::new()
            },
            multipart: if self.body.kind == BodyKind::FormData {
                self.body.multipart.snapshot(cx)
            } else {
                Vec::new()
            },
            auth: self.auth.kind,
            token: auth.token,
            auth_name: auth.name,
            auth_value: auth.value,
            script_before: self.script_before.read(cx).value().to_string(),
            script_after: self.script_after.read(cx).value().to_string(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Collections,
    Environments,
    History,
    Network,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Collections => "Coleções",
            Self::Environments => "Ambientes",
            Self::History => "Histórico",
            Self::Network => "Rede",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TabKey {
    Request(usize),
    Environment(usize),
    Scope(usize),
    Network,
    /// A execução de coleção ou pasta. Só uma aba existe.
    Run,
}

#[derive(Debug, PartialEq, Eq)]
enum Shortcut {
    FocusSearch,
    SearchMove(bool),
    SearchOpen,
    Send,
    Save,
    New,
    Close,
    SwitchTab(bool),
}

fn workspace_shortcut(
    key: &Keystroke,
    dialog_open: bool,
    search_focused: bool,
) -> Option<Shortcut> {
    if dialog_open || key.modifiers.alt || key.modifiers.platform || key.modifiers.function {
        return None;
    }
    match (key.modifiers.control, key.modifiers.shift, key.key.as_str()) {
        (false, false, "down") if search_focused => Some(Shortcut::SearchMove(true)),
        (false, false, "up") if search_focused => Some(Shortcut::SearchMove(false)),
        (false, false, "enter") if search_focused => Some(Shortcut::SearchOpen),
        (true, true, "tab") => Some(Shortcut::SwitchTab(false)),
        (true, false, "tab") => Some(Shortcut::SwitchTab(true)),
        (true, false, "k") => Some(Shortcut::FocusSearch),
        (true, false, "enter") if !search_focused => Some(Shortcut::Send),
        (true, false, "s") => Some(Shortcut::Save),
        (true, false, "n") => Some(Shortcut::New),
        (true, false, "w") => Some(Shortcut::Close),
        _ => None,
    }
}

fn adjacent_index(current: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(match (current, forward) {
        (Some(i), true) if i < last => i + 1,
        (Some(i), false) if i > 0 => i - 1,
        (_, true) => 0,
        (_, false) => last,
    })
}

struct StackedPanel {
    state: Entity<ResizableState>,
    preferred: Option<Pixels>,
    resized: bool,
}

struct Workbench {
    filter: Entity<InputState>,
    store: Store,
    /// Falha do último salvamento.
    save_error: Option<String>,
    /// Só as requisições já abertas ou criadas; a lista apenas cresce.
    drafts: Vec<Draft>,
    /// Abas de coleção e pasta; a lista apenas cresce.
    scopes: Vec<ScopeTab>,
    open_tabs: Vec<TabKey>,
    tab_scroll: ScrollHandle,
    /// Rolagem da área central da requisição.
    workbench_scroll: ScrollHandle,
    /// Topo do painel de resposta no último quadro, em coordenadas da janela
    /// (já incluem o deslocamento da rolagem).
    response_top: std::rc::Rc<std::cell::Cell<Option<Pixels>>>,
    active: Option<TabKey>,
    environments: Vec<Environment>,
    active_environment: Option<usize>,
    /// O ambiente ativo foi escolhido na janela e ainda não foi gravado.
    active_environment_touched: bool,
    environment_popup: Option<EnvironmentPopup>,
    section: Section,
    focus: FocusHandle,
    narrow_sidebar: bool,
    tree: TreeState,
    dialog: Option<Dialog>,
    dialog_focus: FocusHandle,
    /// Onde estava o foco quando a pergunta de fechar a aba apareceu.
    return_focus: Option<FocusHandle>,
    /// Espera do rascunho automático.
    autosave: Option<Task<()>>,
    /// Escolha e leitura do arquivo a importar.
    importing: Option<Task<()>>,
    /// Uma exportação está sendo preparada ou gravada; outra só começa depois.
    export_busy: bool,
    /// Resultado da última exportação feita, mostrado no rodapé.
    export_notice: Option<String>,
    /// Falha da última exportação; sai com a faixa de erros, e não com a de salvamento.
    export_error: Option<String>,
    /// Falha ao guardar os rascunhos; fica até uma gravação dar certo ou até ser dispensada.
    draft_error: Option<String>,
    /// O erro de abertura do arquivo saiu da faixa com o `×`; ele continua bloqueando o
    /// salvamento.
    load_error_hidden: bool,
    /// O fechamento da janela já foi segurado uma vez; salvar no meio faz avisar de novo.
    close_warning: CloseWarning,
    side_by_side: bool,
    stacked_panels: [StackedPanel; RequestTab::ALL.len()],
    history: HistoryPanel,
    network: NetworkPanel,
    /// A execução aberta, se houver aba de execução.
    run_tab: Option<RunTab>,
    oauth: oauth::OAuthPanel,
    completion: completion::CompletionState,
    _filter_subscription: Subscription,
    _shortcut_subscription: Subscription,
}

impl Workbench {
    fn new(
        store: Store,
        network: Arc<Network>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Buscar por nome, método, pasta ou URL")
        });
        let filter_subscription = cx.subscribe_in(
            &filter,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.tree.reset_search();
                }
                if matches!(event, InputEvent::Change | InputEvent::Focus) {
                    this.section = Section::Collections;
                    this.narrow_sidebar = window.viewport_size().width < px(NARROW_WIDTH);
                    cx.notify();
                }
            },
        );

        let window_id = window.window_handle().window_id();
        let workbench = cx.weak_entity();
        let shortcuts = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() != window_id {
                return;
            }
            let _ = workbench.update(cx, |this, cx| {
                let search_focused = this.filter.read(cx).focus_handle(cx).is_focused(window);
                // Os atalhos das abas não valem com a tela de OAuth no lugar delas.
                let covered = this.dialog.is_some() || this.oauth.visible;
                if let Some(shortcut) =
                    workspace_shortcut(&event.keystroke, covered, search_focused)
                {
                    this.tree.close_menu();
                    this.environment_popup = None;
                    this.shortcut(shortcut, window, cx);
                    cx.stop_propagation();
                }
            });
        });
        let workspace = store.workspace();
        let environments = workspace
            .environments
            .iter()
            .enumerate()
            .map(|(slot, environment)| {
                let form = store::env_form(environment);
                Environment::new(&form, Some(slot), window, cx)
            })
            .collect();
        let active_environment = workspace
            .environments
            .iter()
            .position(|environment| environment.id == workspace.active_environment);
        let first_request = workspace
            .collections
            .iter()
            .position(|collection| !collection.requests.is_empty());
        let history = HistoryPanel::new(
            store.history_file(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME")),
        );
        let mut workbench = Self {
            filter,
            store,
            save_error: None,
            drafts: Vec::new(),
            scopes: Vec::new(),
            open_tabs: Vec::new(),
            tab_scroll: ScrollHandle::new(),
            workbench_scroll: ScrollHandle::new(),
            response_top: std::rc::Rc::new(std::cell::Cell::new(None)),
            active: None,
            environments,
            active_environment,
            active_environment_touched: false,
            environment_popup: None,
            section: Section::Collections,
            focus: cx.focus_handle(),
            narrow_sidebar: false,
            tree: TreeState::new(cx),
            dialog: None,
            dialog_focus: cx.focus_handle(),
            return_focus: None,
            autosave: None,
            importing: None,
            export_busy: false,
            export_notice: None,
            export_error: None,
            draft_error: None,
            load_error_hidden: false,
            close_warning: CloseWarning::default(),
            side_by_side: false,
            stacked_panels: std::array::from_fn(|_| StackedPanel {
                state: cx.new(|_| ResizableState::default()),
                preferred: None,
                resized: false,
            }),
            history,
            network: NetworkPanel::new(network, window, cx),
            run_tab: None,
            oauth: oauth::OAuthPanel::default(),
            completion: completion::CompletionState::default(),
            _filter_subscription: filter_subscription,
            _shortcut_subscription: shortcuts,
        };
        if !workbench.restore_drafts(window, cx)
            && let Some(collection) = first_request
        {
            workbench.open_request(collection, 0, window, cx);
        }
        workbench.open_history(cx);
        workbench
    }

    /// Abre a requisição do arquivo, criando o rascunho na primeira vez.
    fn open_request(
        &mut self,
        collection: usize,
        request: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let slot = Some((collection, request));
        let index = match self
            .drafts
            .iter()
            .position(|draft| !draft.removed && draft.slot == slot)
        {
            Some(index) => index,
            None => {
                let index = self.drafts.len();
                let request =
                    self.store.workspace().collections[collection].requests[request].clone();
                self.drafts
                    .push(Draft::new(index, slot, &request, window, cx));
                index
            }
        };
        self.select(index, cx);
    }

    fn shortcut(&mut self, shortcut: Shortcut, window: &mut Window, cx: &mut Context<Self>) {
        match shortcut {
            Shortcut::FocusSearch => {
                self.section = Section::Collections;
                self.narrow_sidebar = window.viewport_size().width < px(NARROW_WIDTH);
                self.filter.update(cx, |input, cx| {
                    input.focus_handle(cx).focus(window, cx);
                    input.select_all(window, cx);
                });
                cx.notify();
            }
            Shortcut::SearchMove(forward) => self.navigate_search(Some(forward), window, cx),
            Shortcut::SearchOpen => self.navigate_search(None, window, cx),
            Shortcut::Send => self.send_or_cancel(window, cx),
            Shortcut::Save => self.save_current(window, cx),
            Shortcut::New => self.new_request(window, cx),
            Shortcut::Close => {
                if let Some(key) = self.active {
                    self.request_close(key, window, cx);
                }
            }
            Shortcut::SwitchTab(forward) => {
                let current = self
                    .open_tabs
                    .iter()
                    .position(|&key| Some(key) == self.active);
                if let Some(next) = adjacent_index(current, self.open_tabs.len(), forward)
                    && Some(next) != current
                {
                    self.open_tab(self.open_tabs[next], cx);
                    self.focus.focus(window, cx);
                }
            }
        }
    }

    fn send_or_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .current_request()
            .is_some_and(|id| matches!(self.drafts[id].response, ResponseState::Sending(_)))
        {
            self.cancel(cx);
        } else {
            self.send(window, cx);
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
        let position = match self.open_tabs.iter().position(|&tab| tab == key) {
            Some(position) => position,
            None => {
                self.open_tabs.push(key);
                self.open_tabs.len() - 1
            }
        };
        if self.active != Some(key)
            && let Some(id) = self.current_request()
        {
            self.discard_custom_method(id);
        }
        self.completion.dismiss();
        self.active = Some(key);
        // Ao voltar à aba, a prévia reflete o que está salvo e o ambiente da tela.
        if key == TabKey::Run {
            self.run_refresh(cx);
        }
        self.oauth.visible = false;
        self.tab_scroll.scroll_to_item(position);
        self.narrow_sidebar = false;
        self.environment_popup = None;
        cx.notify();
    }

    fn close_tab(&mut self, closed: TabKey, cx: &mut Context<Self>) {
        let Some(position) = self.open_tabs.iter().position(|key| *key == closed) else {
            return;
        };
        self.open_tabs.remove(position);
        // Fechar a aba no meio de uma execução a cancela, pelo `Drop` da execução.
        if closed == TabKey::Run {
            self.run_tab = None;
        }
        if let TabKey::Scope(id) = closed {
            self.scopes[id].removed = true;
        }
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
        // A aba que ficou ativa pode ser a de execução, com a prévia desatualizada.
        self.run_refresh(cx);
        cx.notify();
    }

    /// Requisição ainda sem lugar no arquivo, que só entra nele ao salvar.
    fn new_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.drafts.len();
        let draft = Draft::new(index, None, &store::new_request(), window, cx);
        self.drafts.push(draft);
        self.select(index, cx);
        self.focus_name(window, cx);
    }

    fn focus_name(&self, window: &mut Window, _: &mut Context<Self>) {
        let name = self.draft().name.clone();
        window.on_next_frame(move |window, cx| {
            name.read(cx).focus_handle(cx).focus(window, cx);
        });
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
                    .id("request-search")
                    .tooltip(|window, cx| {
                        Tooltip::new("Ctrl+K para buscar, ↑ e ↓ para escolher, Enter para abrir")
                            .build(window, cx)
                    })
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
                                .aria_label("Buscar requisições por nome, método, pasta ou URL"),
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
                            .child("Ctrl+K"),
                    ),
            )
            .child(div().w(px(300.)).min_w(px(150.)))
    }

    fn footer(&self, narrow: bool, side_by_side: bool, cx: &Context<Self>) -> impl IntoElement {
        let sending = self
            .drafts
            .iter()
            .any(|draft| matches!(draft.response, ResponseState::Sending(_)));
        let color = if sending { WARNING } else { SUCCESS };
        let status = if sending { "Enviando…" } else { "Pronto" };
        let unsaved_environment = self.active_environment_unsaved();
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
                    .min_w_0()
                    .text_color(rgb(color))
                    .child(dot(6., color))
                    .child(status)
                    .when(unsaved_environment, |line| {
                        line.child(
                            div()
                                .text_color(rgb(WARNING))
                                .child("· Ambiente ativo não salvo (Ctrl+S)"),
                        )
                    })
                    .when_some(self.export_notice.clone(), |line, notice| {
                        line.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(TEXT_SECONDARY))
                                .child(format!("· {notice}")),
                        )
                    }),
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
                    (Section::Network, IconName::Globe),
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
        let can_add = matches!(self.section, Section::Collections | Section::Environments);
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
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.section.title()),
                    )
                    .when(self.section == Section::Collections, |heading| {
                        heading.child(
                            action("add-collection")
                                .h(px(28.))
                                .px_2()
                                .text_size(px(12.))
                                .child("+ Coleção")
                                .accessibility_label("Nova coleção")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ask_name(
                                        NameTarget::NewCollection,
                                        "Nova coleção",
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    })
                    .when(can_add, |heading| {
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
                                        this.new_in(None, String::new(), window, cx);
                                    } else {
                                        this.new_environment(window, cx);
                                    }
                                })),
                        )
                    }),
            )
            .when(self.section == Section::Collections, |sidebar| {
                sidebar.child(self.transfer_row(cx))
            })
            .child(if self.section == Section::Collections {
                self.collection_tree(cx).into_any_element()
            } else {
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(6.))
                    .pb_3()
                    .child(if self.section == Section::Environments {
                        self.environment_list(cx).into_any_element()
                    } else if self.section == Section::Network {
                        self.network_list(cx).into_any_element()
                    } else {
                        self.history_list(cx).into_any_element()
                    })
                    .into_any_element()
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
                    .track_scroll(&self.tab_scroll)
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
                                self.environment_dirty(id, cx),
                            ),
                            TabKey::Scope(id) => (
                                self.scope_name(id).into(),
                                div()
                                    .font_family(MONO)
                                    .text_size(px(10.))
                                    .text_color(rgb(TEXT_MUTED))
                                    .child("VAR"),
                                self.scope_dirty(id, cx),
                            ),
                            TabKey::Network => (
                                "Rede".into(),
                                div()
                                    .font_family(MONO)
                                    .text_size(px(10.))
                                    .text_color(rgb(TEXT_MUTED))
                                    .child("NET"),
                                self.network_dirty(cx),
                            ),
                            TabKey::Run => (
                                self.run_tab_name().into(),
                                div()
                                    .font_family(MONO)
                                    .text_size(px(10.))
                                    .text_color(rgb(TEXT_MUTED))
                                    .child("EXEC"),
                                false,
                            ),
                        };
                        let active = self.active == Some(key);
                        div()
                            .id(("tab", position))
                            .tooltip(|window, cx| {
                                Tooltip::new(
                                    "Próxima aba (Ctrl+Tab) · Aba anterior (Ctrl+Shift+Tab)",
                                )
                                .build(window, cx)
                            })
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
                                    .accessibility_label(format!("Abrir aba {name}. Próxima aba (Ctrl+Tab). Aba anterior (Ctrl+Shift+Tab)."))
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
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.request_close(key, window, cx)
                                    })),
                            )
                    }))
                    .child(
                        action("add-draft")
                            .tooltip(|window, cx| {
                                Tooltip::new("Nova requisição (Ctrl+N)").build(window, cx)
                            })
                            .w(px(40.))
                            .flex_none()
                            .text_size(px(18.))
                            .child("+")
                            .accessibility_label("Nova requisição (Ctrl+N)")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.new_request(window, cx)),
                            ),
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
        if let Ok(changed) = commit_method(
            &mut draft.editing_custom_method,
            &mut draft.method,
            &mut draft.method_error,
            &candidate,
        ) {
            let select = draft.method_select.clone();
            if changed {
                self.touch(index, cx);
            }
            self.sync_method_select(index, window, cx);
            window.on_next_frame(move |window, cx| {
                select.update(cx, |state, cx| state.focus(window, cx));
            });
        }
        cx.notify();
    }

    fn save_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active {
            Some(TabKey::Request(id)) => {
                self.save_request(id, window, cx);
            }
            Some(TabKey::Environment(id)) => {
                self.save_environment(id, cx);
            }
            Some(TabKey::Scope(id)) => {
                self.save_scope(id, cx);
            }
            Some(TabKey::Network) => {
                self.save_network(cx);
                self.save_active_environment(cx);
            }
            // A execução não tem nada para salvar na aba; o relatório sai pelo botão dela.
            Some(TabKey::Run) => {}
            None => self.save_active_environment(cx),
        }
        self.run_refresh(cx);
    }

    /// Salva a aba e devolve se deu certo.
    fn save_request(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Um verbo digitado e ainda não confirmado também é salvo; se for inválido, nada é.
        self.confirm_custom_method(id, window, cx);
        if self.drafts[id].editing_custom_method {
            self.report_save(Err("Corrija o verbo HTTP antes de salvar.".to_owned()), cx);
            return false;
        }
        let active = self.active_environment_change();
        let saves_active = active != Active::Keep;
        let draft = &self.drafts[id];
        let name = draft.name.read(cx).value();
        let mut notice = None;
        let result = draft
            .edit(cx)
            .and_then(|edit| self.store.save_edit(&edit, active))
            .map(|outcome| {
                let draft = &mut self.drafts[id];
                draft.slot = Some(outcome.slot);
                notice = outcome.notice;
                draft.settle();
                if saves_active {
                    self.active_environment_touched = false;
                }
            })
            .map_err(|error| format!("\"{name}\" não foi salva. {error}"));
        let saved = result.is_ok();
        if saved {
            // A gravação voltou a funcionar: tenta de novo os rascunhos das outras abas.
            self.schedule_autosave(cx);
        }
        self.report_save(result, cx);
        if let Some(notice) = notice {
            self.show_saved_credentials(id, window, cx);
            self.save_error = Some(notice);
        }
        saved
    }

    /// Mostra o que o salvamento manteve do arquivo; o campo vazio na tela o apagaria no
    /// próximo. Recriar os campos não conta como edição.
    fn show_saved_credentials(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((collection, request)) = self.drafts[id].slot else {
            return;
        };
        let saved = &self.store.workspace().collections[collection].requests[request];
        let form = store::form_from_request(saved);
        self.drafts[id].auth = AuthInputs::new(
            TabKey::Request(id),
            form.auth,
            &form.auth_fields(),
            window,
            cx,
        );
        self.drafts[id].headers = PairEditor::new(
            VariableTarget::Request(id),
            PairKind::Headers,
            &form.headers,
            window,
            cx,
        );
        self.drafts[id]
            .inherited_off
            .clone_from(&form.inherited_off);
    }

    /// Salva o ambiente e devolve se deu certo.
    fn save_environment(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let active = if self.active_environment_touched && self.active_environment == Some(id) {
            Active::Saved
        } else {
            self.active_environment_change()
        };
        let saves_active = active != Active::Keep;
        let environment = &self.environments[id];
        let form = environment.form(cx);
        let result = self
            .store
            .save_environment(environment.slot, &form, active)
            .map(|slot| {
                self.environments[id].slot = Some(slot);
                if saves_active {
                    self.active_environment_touched = false;
                }
            })
            .map_err(|error| format!("Ambiente \"{}\" não foi salvo. {error}", form.name));
        let saved = result.is_ok();
        self.report_save(result, cx);
        saved
    }

    fn save_active_environment(&mut self, cx: &mut Context<Self>) {
        let Active::Id(environment) = self.active_environment_change() else {
            return;
        };
        let result = self
            .store
            .save_active_environment(environment)
            .map(|()| self.active_environment_touched = false)
            .map_err(|error| format!("Ambiente ativo não foi salvo. {error}"));
        self.report_save(result, cx);
    }

    fn report_save(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if result.is_ok() {
            self.close_warning.saved();
        }
        self.save_error = result.err();
        cx.notify();
    }

    fn choose_environment(&mut self, id: Option<usize>, cx: &mut Context<Self>) {
        self.active_environment = id;
        self.active_environment_touched = true;
        self.close_warning.edited();
        // A prévia da execução usa o ambiente da tela.
        self.run_refresh(cx);
    }

    /// O ambiente ativo a gravar junto. Um ambiente que ainda não está no arquivo não é
    /// referenciado até ser salvo.
    fn active_environment_change(&self) -> Active {
        if !self.active_environment_touched {
            return Active::Keep;
        }
        let Some(id) = self.active_environment else {
            return Active::Id(String::new());
        };
        self.environments[id].slot.map_or(Active::Keep, |slot| {
            Active::Id(self.store.workspace().environments[slot].id.clone())
        })
    }

    fn active_environment_unsaved(&self) -> bool {
        match self.active_environment_change() {
            Active::Id(id) => id != self.store.workspace().active_environment,
            _ => self.active_environment_touched,
        }
    }

    fn environment_dirty(&self, id: usize, cx: &App) -> bool {
        let environment = &self.environments[id];
        !environment.removed
            && environment.slot.is_none_or(|slot| {
                let saved = &self.store.workspace().environments[slot];
                store::apply_env_form(saved, &environment.form(cx))
                    .map_or(true, |next| next != *saved)
            })
    }

    fn breadcrumb(&self, draft: &Draft) -> String {
        let Some((collection, request)) = draft.slot else {
            return "Rascunho".to_owned();
        };
        let collection = &self.store.workspace().collections[collection];
        let folder = &collection.requests[request].folder;
        if folder.is_empty() {
            collection.name.clone()
        } else {
            format!("{} / {folder}", collection.name)
        }
    }

    /// Erros de abertura, de salvamento e de rascunho. Um não esconde o outro. Só aparecem
    /// os que não foram dispensados.
    fn error_messages(&self) -> Vec<&str> {
        self.save_error
            .as_deref()
            .or_else(|| self.store.load_error().filter(|_| !self.load_error_hidden))
            .into_iter()
            .chain(self.draft_error.as_deref())
            .chain(self.export_error.as_deref())
            .chain(self.history.error())
            .collect()
    }

    /// Dispensa a faixa do topo. Os erros que voltarem aparecem de novo, porque o estado de
    /// cada um foi limpo. O de abertura só sai da tela: o salvamento continua bloqueado.
    fn dismiss_errors(&mut self, cx: &mut Context<Self>) {
        self.save_error = None;
        self.draft_error = None;
        self.export_error = None;
        self.history.dismiss_error();
        self.load_error_hidden = true;
        // Sem a faixa, o próximo fechamento volta a segurar e avisar.
        self.close_warning.edited();
        cx.notify();
    }

    /// Sempre em texto.
    fn error_banner(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let messages = self.error_messages();
        if messages.is_empty() {
            return None;
        }
        let label = messages.join(" ");
        let dismiss = action("dismiss-error")
            .flex_none()
            .h(px(18.))
            .px_2()
            .child("×")
            .accessibility_label("Dispensar erro")
            .on_click(cx.listener(|this, _, _, cx| this.dismiss_errors(cx)));
        Some(
            div()
                .id("file-error")
                .role(Role::Status)
                .aria_label(label)
                .flex()
                .items_start()
                .gap_3()
                .flex_none()
                .px_4()
                .py_2()
                .bg(rgb(DANGER_BANNER_BG))
                .border_b_1()
                .border_color(rgb(DANGER_BANNER_BORDER))
                .text_color(rgb(DANGER_BANNER_TEXT))
                .child(
                    div().flex_1().min_w_0().children(
                        messages
                            .into_iter()
                            .map(|message| div().child(format!("Erro: {message}"))),
                    ),
                )
                .child(dismiss),
        )
    }

    fn request_bar(
        &self,
        window: &Window,
        narrow: bool,
        available: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let request_id = self.current_request().expect("aba de requisição");
        let draft = &self.drafts[request_id];
        let compact_actions = narrow && available < px(300.);
        let action_padding = if compact_actions { px(5.) } else { px(14.) };
        let actions_gap = if compact_actions { px(4.) } else { px(8.) };
        let crumb_min_width = px(320.).min(available);
        let name_width = if narrow {
            px(280.).min((available - px(100.)).max(px(0.)))
        } else {
            px(280.)
        };
        let name_min_width = if narrow {
            px(250.).min(name_width)
        } else {
            px(0.)
        };
        let url_min_width = px(360.).min(available);
        let method_width = if draft.editing_custom_method {
            190.
        } else {
            let extra_chars = draft.method.as_str().len().saturating_sub(6) as f32;
            (104. + extra_chars * 8.).min(176.)
        };
        let sending = matches!(draft.response, ResponseState::Sending(_));
        let save_label = save_label(draft.dirty);
        let send_label = if sending {
            "Cancelar (Ctrl+Enter)"
        } else {
            "Enviar (Ctrl+Enter)"
        };
        let url = draft.url.read(cx).value();
        let resolved = resolve(&url, &self.effective_values(request_id, cx));
        let missing = resolved.missing;
        // Com script de antes e ambiente ativo, a variável sem valor pode ser definida por ele: o
        // aviso é neutro. Sem ambiente, o script não grava nada e a falta continua sendo erro.
        let before_script = self.script_may_define(request_id, cx);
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
        let copy_button = action("copy-curl")
            .accessibility_label("Copiar como cURL")
            .h(px(30.))
            .px(action_padding)
            .gap(px(6.))
            .flex_none()
            .border_1()
            .border_color(rgb(BORDER_STRONG))
            .child(Icon::new(IconName::Copy).size(px(14.)))
            .child("Copiar como cURL")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.copy_curl(request_id, window, cx);
            }));
        let save_button = action("save-request")
            .accessibility_label(save_label)
            .h(px(30.))
            .px(action_padding)
            .gap(px(6.))
            .flex_none()
            .border_1()
            .border_color(rgb(BORDER_STRONG))
            .text_color(rgb(if draft.dirty { TEXT } else { TEXT_MUTED }))
            .child(Icon::new(IconName::Save).size(px(14.)))
            .child(save_label)
            .on_click(cx.listener(|this, _, window, cx| this.save_current(window, cx)));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_5()
                    .when(narrow, |row| row.flex_wrap().min_h(px(40.)).py_1())
                    .when(!narrow, |row| row.h(px(48.)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .when(narrow, |row| row.flex_1().min_w(crumb_min_width))
                            .child(
                                div()
                                    .text_color(rgb(TEXT_MUTED))
                                    .when(narrow, |crumb| crumb.flex_1().min_w_0().truncate())
                                    .when(!narrow, |crumb| crumb.flex_none())
                                    .child(self.breadcrumb(draft)),
                            )
                            .child(div().flex_none().text_color(rgb(TEXT_SUBTLE)).child("/"))
                            .child(
                                div()
                                    .w(name_width)
                                    .when(narrow, |name| name.min_w(name_min_width).flex_none())
                                    .when(!narrow, |name| name.min_w_0())
                                    .child(
                                        Input::new(&draft.name)
                                            .appearance(false)
                                            .aria_label("Nome da requisição")
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD),
                                    ),
                            ),
                    )
                    .when(!narrow, |row| row.child(div().flex_1()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(actions_gap)
                            .when(narrow, |actions| actions.flex_none().ml_auto())
                            .when(!narrow, |actions| actions.flex_none())
                            .child(copy_button)
                            .child(save_button),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .px_5()
                    .pb_3()
                    .flex_none()
                    .when(narrow, |row| row.flex_wrap())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(40.))
                            .when(narrow, |field| field.w_full().min_w(url_min_width))
                            .when(!narrow, |field| field.flex_1().min_w_0())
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
                                    // Antes do campo, que juntaria as linhas do comando.
                                    .capture_action(cx.listener(
                                        move |this, _: &InputPaste, window, cx| {
                                            if this.paste_curl(request_id, window, cx) {
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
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
                                    .child(completion::input_with_completion(
                                        &draft.url,
                                        Some(completion::CompletionSource::Variables(
                                            completion::VariableTarget::Request(request_id),
                                        )),
                                        cx,
                                        Input::new(&draft.url)
                                            .appearance(false)
                                            .font_family(MONO)
                                            .aria_label("URL")
                                            .when(styled_url, |input| {
                                                input.text_color(transparent_black())
                                            })
                                            .w_full(),
                                    )),
                            ),
                    )
                    .when(!narrow, |row| {
                        row.child(
                            div()
                                .id("send-environment")
                                .flex()
                                .items_center()
                                .flex_none()
                                .max_w(px(180.))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(if self.active_environment.is_some() {
                                    SUCCESS
                                } else {
                                    TEXT_MUTED
                                }))
                                .child(self.environment_name(cx)),
                        )
                    })
                    .child(
                        div()
                            .when(narrow, |row| row.w_full().flex().justify_end())
                            .when(!narrow, |row| row.flex_none())
                            .child(
                                action("send")
                                    .accessibility_label(send_label)
                                    .h(px(40.))
                                    .min_w(px(112.))
                                    .px(px(14.))
                                    .flex_none()
                                    .rounded(px(8.))
                                    .bg(rgb(if sending { BG_SEGMENT_ON } else { ACCENT }))
                                    .text_color(rgb(if sending { TEXT } else { ON_ACCENT }))
                                    .hover(move |style| {
                                        style.bg(rgb(if sending { BG_RAISED } else { ACCENT_TEXT }))
                                    })
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(send_label)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.send_or_cancel(window, cx)
                                    })),
                            ),
                    ),
            )
            .children(self.history_notice(request_id, cx))
            .when_some(draft.draft_notice.clone(), |bar, reason| {
                let notice = format!("Sem rascunho automático destas alterações. {reason}");
                bar.child(
                    div()
                        .id("draft-notice")
                        .role(Role::Status)
                        .aria_label(notice.clone())
                        .mx_5()
                        .mb(px(10.))
                        .text_size(px(12.))
                        .text_color(rgb(WARNING))
                        .child(notice),
                )
            })
            .children(self.curl_notice(request_id, cx))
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
                let (text, color) = if before_script {
                    (pending_message(&missing), TEXT_MUTED)
                } else {
                    (
                        format!(
                            "Sem valor para a URL (ambiente \"{}\"): {}",
                            self.environment_name(cx),
                            missing.join(", ")
                        ),
                        DANGER,
                    )
                };
                bar.child(
                    div()
                        .mx_5()
                        .mb(px(10.))
                        .text_size(px(12.))
                        .text_color(rgb(color))
                        .child(text),
                )
            })
    }

    /// Tabela de pares do dono. Escopos só têm a de cabeçalhos.
    fn pair_editor(&self, owner: VariableTarget, kind: PairKind) -> &PairEditor {
        match owner {
            VariableTarget::Request(id) => {
                let draft = &self.drafts[id];
                match kind {
                    PairKind::Params => &draft.parameters,
                    PairKind::Headers => &draft.headers,
                    PairKind::UrlEncoded => &draft.body.urlencoded,
                }
            }
            VariableTarget::Scope(id) => &self.scopes[id].headers,
        }
    }

    fn pair_editor_mut(&mut self, owner: VariableTarget, kind: PairKind) -> &mut PairEditor {
        match owner {
            VariableTarget::Request(id) => {
                let draft = &mut self.drafts[id];
                match kind {
                    PairKind::Params => &mut draft.parameters,
                    PairKind::Headers => &mut draft.headers,
                    PairKind::UrlEncoded => &mut draft.body.urlencoded,
                }
            }
            VariableTarget::Scope(id) => &mut self.scopes[id].headers,
        }
    }

    fn pairs_changed(
        &mut self,
        owner: VariableTarget,
        kind: PairKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let VariableTarget::Request(id) = owner else {
            // A aba do escopo compara o formulário com o arquivo ao desenhar.
            self.close_warning.edited();
            cx.notify();
            return;
        };
        self.touch(id, cx);
        if kind == PairKind::Params
            && let Some(query) = self.pair_editor(owner, kind).url_query(cx)
        {
            let url = &self.drafts[id].url;
            let current = url.read(cx).value();
            let next = store::url_with_query(&current, &query);
            if next != current.as_str() {
                url.update(cx, |input, cx| input.set_value(next, window, cx));
            }
        }
        cx.notify();
    }

    /// O nome de um cabeçalho pode vir de uma variável, que muda fora do editor: as
    /// máscaras são refeitas a cada desenho.
    fn sync_header_masks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A aba de escopo não tem valores de variáveis: nomes com `{{…}}` continuam ocultos.
        if let Some(TabKey::Scope(scope)) = self.active {
            self.scopes[scope]
                .headers
                .sync_masks(&HashMap::new(), window, cx);
        }
        let Some(id) = self.current_request() else {
            return;
        };
        let values = self.effective_values(id, cx);
        self.drafts[id].headers.sync_masks(&values, window, cx);
    }

    fn authorization(&self, cx: &Context<Self>) -> Div {
        let id = self.current_request().expect("aba de requisição");
        let errors = self
            .inspection(id, cx)
            .map(|inspected| inspected.errors)
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.auth_editor(TabKey::Request(id), &self.drafts[id].auth, cx))
            .child(self.effective_rule(id, cx))
            .child(self.oauth_entry(cx))
            .child(div().text_size(px(12.)).text_color(rgb(TEXT_MUTED)).child(
                "A regra em vigor substitui um cabeçalho ou parâmetro de mesmo nome \
                         informado na requisição.",
            ))
            .children(
                errors
                    .into_iter()
                    .filter(|error| error.contains("autenticação"))
                    .map(|error| div().text_color(rgb(DANGER)).child(error)),
            )
    }

    fn request_panel(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let draft = self.draft();
        let strip = tabs()
            .border_t_1()
            .border_color(rgb(BORDER))
            .px_5()
            .gap_x_5()
            .children(RequestTab::ALL.into_iter().enumerate().map(|(index, tab)| {
                let count = match tab {
                    RequestTab::Params => draft.parameters.count(cx),
                    RequestTab::Headers => draft.headers.count(cx),
                    RequestTab::Scripts => draft.script_count(cx),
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
                .when(
                    tab == RequestTab::Auth && draft.auth.kind != myhttp_core::AuthType::None,
                    |button| {
                        button.child(
                            div()
                                .text_color(rgb(TEXT_SUBTLE))
                                .child(format!(" ({})", auth_label(draft.auth.kind))),
                        )
                    },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.draft_mut().request_tab = tab;
                    cx.notify();
                }))
            }));
        let content = match draft.request_tab {
            RequestTab::Params => draft.parameters.render(window, cx),
            RequestTab::Headers => div()
                .flex()
                .flex_col()
                .children(self.inherited_headers_panel(
                    self.current_request().expect("aba de requisição"),
                    cx,
                ))
                .child(draft.headers.render(window, cx)),
            RequestTab::Auth => self.authorization(cx),
            RequestTab::Body => self.body_editor(window, cx),
            RequestTab::Scripts => {
                self.scripts_editor(self.current_request().expect("aba de requisição"), cx)
            }
            RequestTab::Preview => {
                self.preview_panel(self.current_request().expect("aba de requisição"), cx)
            }
        };
        // Raw, GraphQL e Scripts esticam o campo até o fim do painel; as outras abas seguem em bloco.
        let fills = (draft.request_tab == RequestTab::Body && draft.body.fills_height())
            || draft.request_tab == RequestTab::Scripts;
        panel().child(strip).child(
            div()
                .id("request-editor")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_5()
                .pt_3()
                .pb_4()
                .when(fills, |area| area.flex().flex_col())
                .child(content),
        )
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_header_masks(window, cx);
        let client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let padding = window_paddings(window);
        let viewport = window.viewport_size();
        let width = viewport.width - padding.left - padding.right;
        let narrow = width < px(NARROW_WIDTH);
        let side_by_side = self.side_by_side && !narrow;
        let sidebar_open = !narrow || self.narrow_sidebar;
        let available =
            (width - px(72.) - if sidebar_open { px(272.) } else { px(0.) } - px(40.)).max(px(0.));
        let missing_url = self.current_request().is_some_and(|id| {
            let url = self.drafts[id].url.read(cx).value();
            !resolve(&url, &self.effective_values(id, cx))
                .missing
                .is_empty()
        });
        let has_method_error = self
            .current_request()
            .is_some_and(|id| self.drafts[id].method_error.is_some());
        let banner = self.error_banner(cx);
        // 36 px para a primeira mensagem e uma linha para cada outra.
        let banner_height = match self.error_messages().len() {
            0 => 0.,
            count => 18. + 18. * count as f32,
        };
        let has_draft_notice = self
            .current_request()
            .is_some_and(|id| self.drafts[id].draft_notice.is_some());
        let curl_lines = self
            .current_request()
            .map_or(0, |id| self.drafts[id].curl_notice.len());
        // Como no banner: a margem do bloco e uma linha por aviso do histórico.
        let history_height = match self
            .current_request()
            .map_or(0, |id| self.history_notices(id, cx).len())
        {
            0 => 0.,
            count => 10. + 18. * count as f32,
        };
        let extra = px(24.
            * (usize::from(missing_url)
                + usize::from(has_method_error)
                + usize::from(has_draft_notice)
                + curl_lines) as f32
            + banner_height
            + history_height);
        let title_height = if client_decorated {
            TITLE_BAR_HEIGHT
        } else {
            px(0.)
        };
        let reserved = if narrow {
            px(NARROW_CHROME_HEIGHT)
        } else {
            px(CHROME_HEIGHT)
        };
        let panel_floor = if narrow { px(470.) } else { px(230.) };
        let height =
            (viewport.height - padding.top - padding.bottom - title_height - reserved - extra)
                .max(panel_floor);
        let (max_request, max_divider) = request_limits(height, narrow);
        let response_floor = response_min(narrow);
        let panels_floor = if narrow { px(470.) } else { px(220.) };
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
                    RequestTab::Headers => {
                        // Cada herdado é uma linha, com o título do bloco acima da tabela.
                        let inherited = self
                            .inspection(id, cx)
                            .map_or(0, |inspected| inspected.headers.len());
                        let block = if inherited == 0 {
                            0.
                        } else {
                            60. + 34. * inherited as f32
                        };
                        self.drafts[id].headers.preferred_height() + block
                    }
                    RequestTab::Auth => 230.,
                    RequestTab::Body => self.drafts[id].body.preferred_height(),
                    RequestTab::Scripts => 250.,
                    RequestTab::Preview => 260.,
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
                            .size_range(px(80.)..max_divider)
                            .child(self.request_panel(window, cx)),
                    )
                    .child(
                        resizable_panel()
                            .size(height - initial)
                            .size_range(response_floor..Pixels::MAX)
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
                if this.dialog.is_some() {
                    this.close_dialog(window, cx);
                    return;
                }
                if this.dismiss_menu(window, cx) {
                    return;
                }
                if this.oauth.visible {
                    this.oauth.visible = false;
                    cx.notify();
                    return;
                }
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
            // Ctrl+Espaço sem lista (campos sem sugestões): consome a tecla, para não digitar espaço.
            .on_action(|_: &completion::OpenSuggestions, _, cx| cx.stop_propagation())
            .size_full()
            .relative()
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
                        // O botão de fechar próprio não passa pelo aviso da janela.
                        .on_close_window(cx.listener(|this, _, window, cx| {
                            if this.may_close(window, cx) {
                                window.remove_window();
                            }
                        }))
                        .child(div().text_color(rgb(TEXT_SECONDARY)).child("myhttp")),
                )
            })
            .child(self.toolbar())
            .children(banner)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .relative()
                    .child(self.rail(narrow, cx))
                    .when(sidebar_open, |row| row.child(self.sidebar(cx)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .children((!self.oauth.visible).then(|| self.open_requests(cx)))
                            .child(match self.active {
                                _ if self.oauth.visible => self.oauth_screen(cx).into_any_element(),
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
                                    .child(
                                        control("empty-add", "Nova requisição (Ctrl+N)", true)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.new_request(window, cx)
                                            })),
                                    )
                                    .into_any_element(),
                                Some(TabKey::Environment(id)) => {
                                    self.environment_editor(id, window, cx).into_any_element()
                                }
                                Some(TabKey::Scope(id)) => {
                                    self.scope_editor(id, window, cx).into_any_element()
                                }
                                Some(TabKey::Network) => self.network_editor(cx).into_any_element(),
                                Some(TabKey::Run) => self.run_editor(cx).into_any_element(),
                                Some(TabKey::Request(_)) => div()
                                    .id("workbench")
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.workbench_scroll)
                                    .child(self.request_bar(window, narrow, available, cx))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_h(panels_floor)
                                            .flex()
                                            .flex_col()
                                            .children(panels),
                                    )
                                    .into_any_element(),
                            }),
                    ),
            )
            .child(self.footer(narrow, side_by_side, cx))
            .when_some(self.completion_view(window, cx), |workspace, list| {
                workspace.child(list)
            })
            .children(self.dialog_layer(cx))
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

/// Piso da resposta no empilhado: o divisor nunca a leva abaixo disso.
fn response_min(narrow: bool) -> Pixels {
    if narrow { px(280.) } else { px(110.) }
}

/// Limites do empilhado, sobre a altura da área dos painéis: a altura inicial da requisição
/// (46%, no mínimo o piso) e o máximo do divisor, que deixa à resposta o seu piso. Na área
/// baixa o máximo do divisor nunca fica abaixo da altura inicial, para que a inicial caiba.
fn request_limits(height: Pixels, narrow: bool) -> (Pixels, Pixels) {
    let request_floor = if narrow { px(190.) } else { px(110.) };
    let max_initial = (height * 0.46).max(request_floor);
    let max_divider = (height - response_min(narrow)).max(max_initial);
    (max_initial, max_divider)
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
        .flex_wrap()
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
        .flex_none()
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
    let data_home = std::env::var_os("XDG_DATA_HOME");
    let home = std::env::var_os("HOME");
    let workspace = store::file_path(std::env::args_os().nth(1), data_home.clone(), home.clone());
    // Sempre no diretório de dados, mesmo quando o workspace vem por argumento.
    let network_directory =
        store::file_path(None, data_home, home).and_then(|file| Some(file.parent()?.join("rede")));
    let network = Arc::new(Network::open(network_directory, workspace.as_deref()));
    let store = Store::open(workspace);
    application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        theme::apply(cx);
        cx.bind_keys(workspace_bindings());
        cx.bind_keys(completion::bindings());
        tree::bind_keys(cx);
        dialog::bind_keys(cx);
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
                    let view = Workbench::new(store, network, window, cx);
                    view.focus.focus(window, cx);
                    let workbench = cx.weak_entity();
                    window.on_window_should_close(cx, move |window, cx| {
                        workbench
                            .update(cx, |this, cx| this.may_close(window, cx))
                            .unwrap_or(true)
                    });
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
    use super::{
        DismissPopup, FocusNextControl, FocusPreviousControl, HttpMethod, InputEscape, Shortcut,
        adjacent_index, commit_method, request_limits, try_update_method, workspace_bindings,
        workspace_shortcut,
    };
    use crate::{
        completion::{self, OpenSuggestions},
        tree,
    };
    use gpui_kit::{
        KeyBinding, KeyContext, Keymap, Keystroke, Pixels,
        component::input::{IndentInline, OutdentInline},
        px,
    };

    #[test]
    fn divisor_vai_alem_dos_46_por_cento_e_deixa_a_resposta_no_piso() {
        let close = |value: Pixels, expected: f32| (f32::from(value) - expected).abs() < 0.01;
        let (initial, divider) = request_limits(px(1000.), false);
        assert!(close(initial, 460.), "altura inicial {initial:?}");
        assert!(close(divider, 890.), "máximo do divisor {divider:?}");
        let (initial, divider) = request_limits(px(1000.), true);
        assert!(close(initial, 460.), "altura inicial {initial:?}");
        assert!(close(divider, 720.), "máximo do divisor {divider:?}");
    }

    #[test]
    fn na_janela_baixa_a_inicial_cabe_no_maximo_do_divisor() {
        // Empilhado estreito a 470 px: 46% (216 px) passa do que sobra à resposta (190 px).
        for (height, narrow) in [(px(230.), false), (px(470.), true), (px(518.), true)] {
            let (initial, divider) = request_limits(height, narrow);
            assert!(initial <= divider, "{height:?} narrow={narrow}");
        }
    }

    #[test]
    fn atalhos_do_editor_vencem_no_keymap() {
        let mut keymap = Keymap::new(vec![
            KeyBinding::new("tab", IndentInline, Some("Input")),
            KeyBinding::new("shift-tab", OutdentInline, Some("Input")),
            KeyBinding::new("escape", InputEscape, Some("Input")),
        ]);
        keymap.add_bindings(workspace_bindings());
        keymap.add_bindings(tree::bindings());
        keymap.add_bindings(completion::bindings());

        for editor in ["Input", "Input mode=editor"] {
            let ctx = [
                KeyContext::parse("MyhttpWorkspace").unwrap(),
                KeyContext::parse(editor).unwrap(),
            ];
            let lookup = |k| {
                keymap
                    .bindings_for_input(&[Keystroke::parse(k).unwrap()], &ctx)
                    .0
            };
            let (tab, shift_tab, esc) = (lookup("tab"), lookup("shift-tab"), lookup("escape"));
            assert!(tab[0].action().as_any().is::<IndentInline>());
            assert!(tab[1].action().as_any().is::<FocusNextControl>());
            assert!(shift_tab[0].action().as_any().is::<OutdentInline>());
            assert!(shift_tab[1].action().as_any().is::<FocusPreviousControl>());
            assert!(esc[0].action().as_any().is::<InputEscape>());
            assert!(esc[1].action().as_any().is::<DismissPopup>());
            assert!(lookup("delete").is_empty());
            // Ctrl+Espaço abre a lista nos campos de texto, e só nele.
            let ctrl_space = lookup("ctrl-space");
            assert_eq!(ctrl_space.len(), 1, "{editor}");
            assert!(ctrl_space[0].action().as_any().is::<OpenSuggestions>());
        }
    }

    #[test]
    fn preserva_atalhos_do_editor_e_limita_as_setas_a_busca() {
        let route =
            |k, dialog, search| workspace_shortcut(&Keystroke::parse(k).unwrap(), dialog, search);
        let editor_keys = [
            "enter",
            "shift-enter",
            "up",
            "down",
            "left",
            "right",
            "tab",
            "shift-tab",
            "escape",
            "delete",
            "ctrl-a",
            "ctrl-c",
            "ctrl-v",
            "ctrl-x",
            "ctrl-f",
            "ctrl-h",
            "ctrl-z",
            "ctrl-y",
            "ctrl-[",
            "ctrl-]",
            "ctrl-shift-s",
            "ctrl-space",
        ];
        for key in editor_keys {
            assert_eq!(route(key, false, false), None, "{key}");
        }
        for (key, expected) in [
            ("ctrl-enter", Shortcut::Send),
            ("ctrl-k", Shortcut::FocusSearch),
            ("ctrl-s", Shortcut::Save),
            ("ctrl-n", Shortcut::New),
            ("ctrl-w", Shortcut::Close),
            ("ctrl-tab", Shortcut::SwitchTab(true)),
            ("ctrl-shift-tab", Shortcut::SwitchTab(false)),
        ] {
            assert_eq!(route(key, false, false), Some(expected), "{key}");
        }
        for (key, expected) in [
            ("down", Shortcut::SearchMove(true)),
            ("up", Shortcut::SearchMove(false)),
            ("enter", Shortcut::SearchOpen),
        ] {
            assert_eq!(route(key, false, true), Some(expected), "{key}");
        }
        for key in ["shift-down", "left", "backspace", "ctrl-a", "ctrl-enter"] {
            assert_eq!(route(key, false, true), None, "{key}");
        }
        for key in [
            "enter",
            "ctrl-enter",
            "ctrl-k",
            "ctrl-s",
            "ctrl-tab",
            "down",
        ] {
            assert_eq!(route(key, true, true), None, "{key}");
        }
    }

    #[test]
    fn navega_em_ambos_os_sentidos_inclusive_nas_extremidades() {
        assert_eq!(adjacent_index(None, 0, true), None);
        assert_eq!(adjacent_index(None, 3, true), Some(0));
        assert_eq!(adjacent_index(None, 3, false), Some(2));
        assert_eq!(adjacent_index(Some(1), 3, true), Some(2));
        assert_eq!(adjacent_index(Some(1), 3, false), Some(0));
        assert_eq!(adjacent_index(Some(2), 3, true), Some(0));
        assert_eq!(adjacent_index(Some(0), 3, false), Some(2));
    }

    #[test]
    fn a_typed_verb_is_committed_before_it_is_used() {
        let mut current = HttpMethod::parse("GET").unwrap();
        let mut error = None;
        let mut editing = true;

        assert!(commit_method(&mut editing, &mut current, &mut error, "GET /").is_err());
        assert!(editing, "um verbo inválido não pode liberar o envio");
        assert_eq!(current.as_str(), "GET");
        assert!(error.is_some());

        assert!(commit_method(&mut editing, &mut current, &mut error, "head").unwrap());
        assert!(!editing);
        assert_eq!(current.as_str(), "HEAD");
        assert!(error.is_none());

        // Com o campo fechado, o texto que sobrou nele não vale.
        assert!(!commit_method(&mut editing, &mut current, &mut error, "put").unwrap());
        assert_eq!(current.as_str(), "HEAD");
    }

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
