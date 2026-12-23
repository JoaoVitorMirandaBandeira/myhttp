//! Sugestões pequenas para campos de uma linha: variáveis `{{nome}}`, nomes de
//! cabeçalho e valores comuns de `Accept` e `Content-Type`. No editor de scripts, o
//! que `env`, `req`, `res` e `faker` oferecem, em `script`.

use gpui_kit::{
    component::input::{EditorState, Enter, Escape, IndentInline, InputState, MoveDown, MoveUp},
    prelude::*,
    *,
};
use myhttp_core::is_variable_name;

use crate::{
    TabKey, Workbench,
    store::{NodeRef, Scopes, UsedVariable, new_request},
    theme::*,
};

mod script;

actions!(completion, [OpenSuggestions]);

/// Ctrl+Espaço nos campos de texto: abre as sugestões do campo com foco, mesmo sem texto novo.
pub fn bindings() -> [KeyBinding; 1] {
    [KeyBinding::new(
        "ctrl-space",
        OpenSuggestions,
        Some("Input"),
    )]
}

pub const HEADER_NAMES: [&str; 16] = [
    "Accept",
    "Content-Type",
    "Authorization",
    "User-Agent",
    "Cookie",
    "Cache-Control",
    "Accept-Encoding",
    "Accept-Language",
    "Host",
    "Origin",
    "Referer",
    "If-None-Match",
    "X-Api-Key",
    "X-Correlation-Id",
    "X-Request-Id",
    "X-Requested-With",
];

pub const ACCEPT_VALUES: [&str; 7] = [
    "application/json",
    "application/xml",
    "multipart/form-data",
    "text/html",
    "text/plain",
    "application/*",
    "*/*",
];

pub const CONTENT_TYPE_VALUES: [&str; 8] = [
    "application/json",
    "application/json; charset=utf-8",
    "application/x-www-form-urlencoded",
    "application/xml",
    "application/octet-stream",
    "multipart/form-data",
    "text/html; charset=utf-8",
    "text/plain; charset=utf-8",
];

/// Trecho `{{…` ainda aberto no cursor. `end` cobre um `}}` que já esteja depois do
/// cursor, para escolher sem duplicar as chaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariableFragment {
    pub start: usize,
    pub end: usize,
    pub query: String,
}

fn editor_variable_name(name: &str) -> bool {
    is_variable_name(name) && !name.contains([',', '[', ']'])
}

/// O `}}` só pode ser reaproveitado se as chaves de objetos/arrays antes da referência
/// ainda tiverem fechamento suficiente depois dele; senão ele fecha o JSON, não a variável.
fn editor_closer_is_reference(text: &str, start: usize, close_end: usize) -> bool {
    let mut in_string = false;
    let mut escaped = false;
    let mut pending = Vec::new();
    let bytes = text.as_bytes();
    for &byte in &bytes[..start] {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => pending.push(b'}'),
            b'[' => pending.push(b']'),
            b'}' | b']' if pending.last() == Some(&byte) => {
                pending.pop();
            }
            _ => {}
        }
    }
    if pending.is_empty() {
        return true;
    }
    for &byte in &bytes[close_end..] {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => pending.push(b'}'),
            b'[' => pending.push(b']'),
            b'}' | b']' if pending.last() == Some(&byte) => {
                pending.pop();
                if pending.is_empty() {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Diz se a posição está dentro de uma string JSON, respeitando escapes.
fn editor_in_string_at(text: &str, index: usize) -> bool {
    let mut in_string = false;
    let mut escaped = false;
    for &byte in &text.as_bytes()[..index] {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
        }
    }
    in_string
}

fn variable_fragment_with(text: &str, cursor: usize, editor: bool) -> Option<VariableFragment> {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let before = &text[..cursor];
    let start = before.rfind("{{")?;
    let typed = &before[start + 2..];
    if typed.contains("}}") || typed.contains(['{', '}', '"', '\r', '\n']) {
        return None;
    }
    let tail = &text[cursor..];
    let end = match tail.find("}}") {
        Some(close) => {
            let close_start = cursor + close;
            // Dentro de uma string, o `}}` antes das aspas faz parte do texto e
            // fecha a referência em vez de um objeto JSON.
            let inside_string = editor
                && editor_in_string_at(text, start)
                && editor_in_string_at(text, close_start);
            // Nome vazio ou só com espaços (`{{|}}`) também é absorvido: escolher põe `{{nome}}`.
            let candidate = format!("{}{}", typed, &tail[..close]);
            let candidate = candidate.trim();
            let closes_reference = if editor && !inside_string {
                editor_closer_is_reference(text, start, close_start + 2)
            } else {
                true
            };
            let named = if editor && !inside_string {
                candidate.is_empty() || editor_variable_name(candidate)
            } else {
                candidate.is_empty() || is_variable_name(candidate)
            };
            if named && closes_reference {
                close_start + 2
            } else {
                cursor
            }
        }
        None => cursor,
    };
    Some(VariableFragment {
        start,
        end,
        query: typed.trim().to_owned(),
    })
}

/// Acha o `{{` aberto mais próximo antes do cursor em campos de uma linha. Um `}}` entre
/// ele e o cursor já fechou a referência, e um `}}` depois pode ser reaproveitado.
pub fn variable_fragment(text: &str, cursor: usize) -> Option<VariableFragment> {
    variable_fragment_with(text, cursor, false)
}

/// No editor de várias linhas, só reaproveita o `}}` que de fato fecha a referência.
pub fn variable_fragment_in_editor(text: &str, cursor: usize) -> Option<VariableFragment> {
    variable_fragment_with(text, cursor, true)
}

/// Filtra sem diferenciar maiúsculas nem minúsculas.
pub fn matches_query(label: &str, query: &str) -> bool {
    let query = query.trim();
    query.is_empty() || label.to_lowercase().contains(&query.to_lowercase())
}

pub fn filter_items<T: Clone>(items: &[T], query: &str, label: impl Fn(&T) -> &str) -> Vec<T> {
    items
        .iter()
        .filter(|item| matches_query(label(item), query))
        .cloned()
        .collect()
}

pub fn filter_strs<'a>(items: &[&'a str], query: &str) -> Vec<&'a str> {
    items
        .iter()
        .copied()
        .filter(|label| matches_query(label, query))
        .collect()
}

/// Troca o trecho aberto por `{{nome}}` e devolve o texto completo e o cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariableEdit {
    pub range: std::ops::Range<usize>,
    pub text: String,
    pub cursor: usize,
}

fn apply_variable_with(
    text: &str,
    cursor: usize,
    name: &str,
    editor: bool,
) -> Option<VariableEdit> {
    let fragment = variable_fragment_with(text, cursor, editor)?;
    let inserted = format!("{}{}{}", "{{", name, "}}");
    let mut out = String::with_capacity(text.len() + inserted.len());
    out.push_str(&text[..fragment.start]);
    out.push_str(&inserted);
    out.push_str(&text[fragment.end..]);
    Some(VariableEdit {
        range: fragment.start..fragment.end,
        text: out,
        cursor: fragment.start + inserted.len(),
    })
}

pub fn apply_variable(text: &str, cursor: usize, name: &str) -> Option<VariableEdit> {
    apply_variable_with(text, cursor, name, false)
}

pub fn apply_variable_in_editor(text: &str, cursor: usize, name: &str) -> Option<VariableEdit> {
    apply_variable_with(text, cursor, name, true)
}

/// Valores comuns para o cabeçalho informado, sem diferenciar maiúsculas.
pub fn header_options(name: &str) -> &'static [&'static str] {
    let name = name.trim();
    if name.eq_ignore_ascii_case("accept") {
        &ACCEPT_VALUES
    } else if name.eq_ignore_ascii_case("content-type") {
        &CONTENT_TYPE_VALUES
    } else {
        &[]
    }
}

/// Sem pedido, a lista some com o texto vazio ou com um nome já completo. A pedido, mostra o que
/// combina com o texto, inclusive o nome completo.
fn header_suggestions(options: &[&str], query: &str, on_demand: bool) -> Vec<Suggestion> {
    let query = query.trim();
    if !on_demand
        && (query.is_empty()
            || options
                .iter()
                .any(|option| option.eq_ignore_ascii_case(query)))
    {
        return Vec::new();
    }
    filter_strs(options, query)
        .into_iter()
        .map(|label| Suggestion {
            label: label.to_owned(),
            value: None,
            origin: None,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    pub value: Option<String>,
    pub origin: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompletionKind {
    Variable,
    Text,
    /// Editor de scripts; `after` diz se é o script de depois da resposta, e `on_demand` se a lista
    /// foi pedida com Ctrl+Espaço, o que a aceitação também precisa saber.
    Script {
        after: bool,
        on_demand: bool,
    },
}

#[derive(Clone)]
enum CompletionTarget {
    Input(Entity<InputState>),
    Editor(Entity<EditorState>),
}

impl CompletionTarget {
    fn entity_id(&self) -> EntityId {
        match self {
            Self::Input(input) => input.entity_id(),
            Self::Editor(editor) => editor.entity_id(),
        }
    }

    fn value(&self, cx: &App) -> String {
        match self {
            Self::Input(input) => input.read(cx).value().to_string(),
            Self::Editor(editor) => editor.read(cx).value().to_string(),
        }
    }

    fn cursor(&self, cx: &App) -> usize {
        match self {
            Self::Input(input) => input.read(cx).cursor(),
            Self::Editor(editor) => editor.read(cx).cursor(),
        }
    }

    /// Se o campo tem o foco; Ctrl+Espaço só abre a lista dele.
    fn focused(&self, window: &Window, cx: &App) -> bool {
        match self {
            Self::Input(input) => input.read(cx).focus_handle(cx).is_focused(window),
            Self::Editor(editor) => editor.read(cx).focus_handle(cx).is_focused(window),
        }
    }

    fn selected_range(&self, cx: &App) -> std::ops::Range<usize> {
        match self {
            Self::Input(input) => input.read(cx).selected_range(),
            Self::Editor(editor) => editor.read(cx).selected_range(),
        }
    }

    fn bounds(&self, cx: &App) -> Bounds<Pixels> {
        match self {
            Self::Input(input) => input.read(cx).input_bounds(),
            Self::Editor(editor) => {
                let state = editor.read(cx);
                let cursor = state.cursor();
                let bounds = state
                    .prepaint_caret_geometry()
                    .map(|geometry| {
                        let caret = geometry.cursor_bounds();
                        Bounds::new(
                            point(caret.left(), caret.top() + geometry.scroll_offset().y),
                            size(
                                caret.size.width.max(px(1.)),
                                geometry.line_height().max(px(1.)),
                            ),
                        )
                    })
                    .or_else(|| state.range_to_bounds(&(cursor..cursor)))
                    .unwrap_or_else(|| state.input_bounds());
                Bounds::new(
                    bounds.origin,
                    size(
                        bounds.size.width.max(px(1.)),
                        bounds.size.height.max(px(1.)),
                    ),
                )
            }
        }
    }
}

struct OpenCompletion {
    target: CompletionTarget,
    kind: CompletionKind,
    suggestions: Vec<Suggestion>,
    selected: usize,
    cursor: usize,
}

impl OpenCompletion {
    /// A lista só vale enquanto o cursor é o de quando abriu e nada está selecionado; qualquer
    /// movimento ou seleção a esconde, inclusive Shift+setas.
    fn current(&self, cx: &App) -> bool {
        self.target.cursor(cx) == self.cursor && self.target.selected_range(cx).is_empty()
    }
}

#[derive(Default)]
pub struct CompletionState {
    open: Option<OpenCompletion>,
    scroll: ScrollHandle,
    /// Editor de scripts, texto e cursor logo depois de uma escolha. A troca emite `Change`, que é
    /// o eco dela e não deve reabrir a lista.
    accepted: Option<(EntityId, String, usize)>,
}

/// Diz se a mudança é o eco da escolha guardada: mesmo alvo, texto e cursor. O eco pode vir mais
/// de uma vez, então só uma mudança diferente gasta a escolha.
fn is_echo<T: PartialEq>(
    accepted: &mut Option<(T, String, usize)>,
    target: T,
    text: &str,
    cursor: usize,
) -> bool {
    let echo = accepted
        .as_ref()
        .is_some_and(|(id, value, at)| *id == target && value == text && *at == cursor);
    if !echo {
        *accepted = None;
    }
    echo
}

impl CompletionState {
    fn is_open_for(&self, id: EntityId) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| open.target.entity_id() == id)
    }

    pub fn dismiss(&mut self) {
        self.open = None;
    }
}

#[derive(Clone, Copy)]
pub enum VariableTarget {
    Request(usize),
    Scope(usize),
}

/// De onde vêm as sugestões de um campo. A assinatura de `Change` e Ctrl+Espaço usam a mesma fonte,
/// e só a mudança de texto altera a aba: Ctrl+Espaço não marca nada.
#[derive(Clone)]
pub enum CompletionSource {
    Variables(VariableTarget),
    /// Cabeçalho da requisição ou do escopo: as variáveis no nome vêm do dono da tabela.
    HeaderKey {
        target: VariableTarget,
    },
    HeaderValue {
        target: VariableTarget,
        key: Entity<InputState>,
    },
    Script {
        request: usize,
        after: bool,
    },
}

/// A fonte de variáveis da autenticação; abas sem variáveis não têm sugestões.
pub fn auth_source(target: TabKey) -> Option<CompletionSource> {
    match target {
        TabKey::Request(id) => Some(CompletionSource::Variables(VariableTarget::Request(id))),
        TabKey::Scope(id) => Some(CompletionSource::Variables(VariableTarget::Scope(id))),
        TabKey::Environment(_) | TabKey::Network | TabKey::Run => None,
    }
}

/// Envolve um campo de uma linha com os atalhos da lista. `source` é `None` para campos sem
/// sugestões, que ainda assim consomem Ctrl+Espaço para não digitar espaço.
pub fn input_with_completion<E: IntoElement + 'static>(
    state: &Entity<InputState>,
    source: Option<CompletionSource>,
    cx: &Context<Workbench>,
    child: E,
) -> Div {
    with_completion_actions(CompletionTarget::Input(state.clone()), source, cx, child)
}

/// Envolve um editor de várias linhas com os atalhos da lista de variáveis.
pub fn editor_with_completion<E: IntoElement + 'static>(
    state: &Entity<EditorState>,
    source: Option<CompletionSource>,
    cx: &Context<Workbench>,
    child: E,
) -> Div {
    with_completion_actions(CompletionTarget::Editor(state.clone()), source, cx, child)
}

fn with_completion_actions<E: IntoElement + 'static>(
    target: CompletionTarget,
    source: Option<CompletionSource>,
    cx: &Context<Workbench>,
    child: E,
) -> Div {
    let id = target.entity_id();
    div()
        .relative()
        .w_full()
        .capture_action(cx.listener(move |this, _: &MoveDown, _window, cx| {
            if this.completion_move(id, true, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(move |this, _: &MoveUp, _window, cx| {
            if this.completion_move(id, false, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(move |this, _: &Escape, _window, cx| {
            if this.completion_close_for(id, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if action.secondary {
                return;
            }
            if this.completion_accept_input(id, window, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(move |this, _: &IndentInline, window, cx| {
            if this.completion_accept_input(id, window, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(move |this, _: &OpenSuggestions, window, cx| {
            // Só abre a lista do campo que tem o foco, por exemplo não a do editor quando o foco
            // está na busca dentro dele. Sempre consome a tecla: Ctrl+Espaço não digita espaço.
            if target.focused(window, cx) {
                this.completion_open_requested(source.as_ref(), &target, cx);
            }
            cx.stop_propagation();
        }))
        .capture_any_mouse_down(cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
            this.completion_close_for(id, cx);
        }))
        .child(child)
}

impl Workbench {
    fn scope_scopes(&self, id: usize, cx: &App) -> Option<Scopes> {
        let node = &self.scopes.get(id)?.node;
        let (collection_id, folder) = match node {
            NodeRef::Collection(collection) => (collection.as_str(), String::new()),
            NodeRef::Folder { collection, path } => (collection.as_str(), path.clone()),
            NodeRef::Request(_) => return None,
        };
        let mut base = new_request();
        base.folder = folder;
        self.store
            .scopes(None, Some(collection_id), Some(&base), &self.screen(cx))
            .ok()
    }

    fn variable_suggestions(
        &self,
        target: VariableTarget,
        query: &str,
        cx: &App,
    ) -> Vec<Suggestion> {
        let variables = match target {
            VariableTarget::Request(id) => {
                let Some(scopes) = self.request_scopes(id, cx) else {
                    return Vec::new();
                };
                let request = self.drafts[id]
                    .edit(cx)
                    .ok()
                    .and_then(|edit| self.store.edited(&edit).ok());
                scopes.available_for_screen(request.as_ref(), query)
            }
            VariableTarget::Scope(id) => {
                let Some(scopes) = self.scope_scopes(id, cx) else {
                    return Vec::new();
                };
                if query.is_empty() {
                    scopes.available()
                } else {
                    scopes.available_matching(None, query)
                }
            }
        };
        filter_items(&variables, query, |variable| variable.name.as_str())
            .into_iter()
            .map(|variable: UsedVariable| Suggestion {
                label: variable.name,
                value: Some(if variable.value.is_empty() {
                    "(vazio)".to_owned()
                } else {
                    variable.value
                }),
                origin: Some(variable.origin),
            })
            .collect()
    }

    fn set_completion(
        &mut self,
        target: CompletionTarget,
        kind: CompletionKind,
        suggestions: Vec<Suggestion>,
        cx: &mut Context<Self>,
    ) {
        if suggestions.is_empty() {
            if self.completion.is_open_for(target.entity_id()) {
                self.completion.open = None;
                cx.notify();
            }
            return;
        }
        let cursor = target.cursor(cx);
        self.completion.open = Some(OpenCompletion {
            target,
            kind,
            suggestions,
            selected: 0,
            cursor,
        });
        self.completion.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn completion_blurred_for(&mut self, id: EntityId, cx: &mut Context<Self>) {
        if self.completion.is_open_for(id) {
            self.completion.open = None;
            cx.notify();
        }
    }

    pub fn completion_blurred(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
        self.completion_blurred_for(input.entity_id(), cx);
    }

    pub fn completion_editor_blurred(
        &mut self,
        editor: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) {
        self.completion_blurred_for(editor.entity_id(), cx);
    }

    /// O editor ainda não pintou o cursor novo neste quadro; pede mais um
    /// desenho para a lista usar a geometria atualizada do cursor.
    pub fn completion_refresh_anchor_after_paint(
        &self,
        editor: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.completion.is_open_for(editor.entity_id()) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    }

    fn completion_close_for(&mut self, id: EntityId, cx: &mut Context<Self>) -> bool {
        if self.completion.is_open_for(id) {
            let current = self
                .completion
                .open
                .as_ref()
                .is_some_and(|open| open.current(cx));
            self.completion.open = None;
            cx.notify();
            current
        } else {
            false
        }
    }

    fn completion_move(&mut self, id: EntityId, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.completion.open.as_mut() else {
            return false;
        };
        if open.target.entity_id() != id {
            return false;
        }
        if !open.current(cx) {
            self.completion.open = None;
            cx.notify();
            return false;
        }
        let len = open.suggestions.len();
        if len == 0 {
            return false;
        }
        open.selected = if forward {
            (open.selected + 1) % len
        } else {
            (open.selected + len - 1) % len
        };
        let selected = open.selected;
        self.completion.scroll.scroll_to_item(selected);
        cx.notify();
        true
    }

    fn completion_accept_input(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(open) = self.completion.open.as_ref() else {
            return false;
        };
        if open.target.entity_id() != id {
            return false;
        }
        let target = open.target.clone();
        let kind = open.kind;
        let current = open.current(cx);
        let Some(suggestion) = open.suggestions.get(open.selected).cloned() else {
            self.completion.open = None;
            cx.notify();
            return false;
        };
        if !current {
            self.completion.open = None;
            cx.notify();
            return false;
        }
        let text = target.value(cx);
        let cursor = target.cursor(cx);
        if let CompletionKind::Script { after, on_demand } = kind {
            self.completion.open = None;
            let (CompletionTarget::Editor(editor), Some(fragment)) =
                (&target, script::fragment(&text, cursor, after, on_demand))
            else {
                cx.notify();
                return false;
            };
            let (range, inserted) = script::replacement(&text, &fragment, &suggestion.label);
            let cursor_after = range.start + inserted.len();
            editor.update(cx, |state, cx| {
                state.set_selected_range(range.clone(), cx);
                state.replace(inserted, window, cx);
                state.set_selected_range(cursor_after..cursor_after, cx);
            });
            // A lista fica fechada depois da escolha, mesmo que a troca reabra por prefixo: o
            // `Change` que ela emite chega com este texto e cursor, e é ignorado.
            let (value, at) = {
                let state = editor.read(cx);
                (state.value().to_string(), state.cursor())
            };
            self.completion.open = None;
            self.completion.accepted = Some((editor.entity_id(), value, at));
            cx.notify();
            return true;
        }
        if kind == CompletionKind::Variable {
            let edit = match &target {
                CompletionTarget::Input(_) => apply_variable(&text, cursor, &suggestion.label),
                CompletionTarget::Editor(_) => {
                    apply_variable_in_editor(&text, cursor, &suggestion.label)
                }
            };
            let Some(edit) = edit else {
                self.completion.open = None;
                cx.notify();
                return false;
            };
            self.completion.open = None;
            let inserted = format!("{}{}{}", "{{", suggestion.label, "}}");
            match &target {
                CompletionTarget::Input(input) => {
                    input.update(cx, |state, cx| {
                        state.set_selected_range(edit.range.clone(), cx);
                        state.replace(inserted, window, cx);
                        state.set_selected_range(edit.cursor..edit.cursor, cx);
                    });
                }
                CompletionTarget::Editor(editor) => {
                    editor.update(cx, |state, cx| {
                        state.set_selected_range(edit.range.clone(), cx);
                        state.replace(inserted, window, cx);
                        state.set_selected_range(edit.cursor..edit.cursor, cx);
                    });
                }
            }
        } else {
            let len = text.len();
            let label = suggestion.label.clone();
            self.completion.open = None;
            if let CompletionTarget::Input(input) = &target {
                input.update(cx, |state, cx| {
                    state.set_selected_range(0..len, cx);
                    state.replace(label.clone(), window, cx);
                    state.set_selected_range(label.len()..label.len(), cx);
                });
            }
        }
        // A troca emite Change: a lista fica fechada depois de escolher.
        self.completion.open = None;
        cx.notify();
        true
    }

    fn completion_pick(
        &mut self,
        id: EntityId,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.completion.open.as_mut() else {
            return;
        };
        if open.target.entity_id() != id || index >= open.suggestions.len() {
            return;
        }
        open.selected = index;
        self.completion_accept_input(id, window, cx);
    }

    fn completion_dismiss(&mut self, cx: &mut Context<Self>) {
        if self.completion.open.take().is_some() {
            cx.notify();
        }
    }

    fn completion_variables_from(
        &mut self,
        scope: VariableTarget,
        target: CompletionTarget,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor) = (target.value(cx), target.cursor(cx));
        let fragment = match &target {
            CompletionTarget::Input(_) => variable_fragment(&text, cursor),
            CompletionTarget::Editor(_) => variable_fragment_in_editor(&text, cursor),
        };
        let Some(fragment) = fragment else {
            if self.completion.is_open_for(target.entity_id()) {
                self.completion.open = None;
                cx.notify();
            }
            return;
        };
        let suggestions = self.variable_suggestions(scope, &fragment.query, cx);
        self.set_completion(target, CompletionKind::Variable, suggestions, cx);
    }

    pub fn completion_variables_changed(
        &mut self,
        request: usize,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        self.completion_variables_from(
            VariableTarget::Request(request),
            CompletionTarget::Input(input.clone()),
            cx,
        );
    }

    pub fn completion_editor_variables_changed(
        &mut self,
        request: usize,
        editor: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) {
        self.completion_variables_from(
            VariableTarget::Request(request),
            CompletionTarget::Editor(editor.clone()),
            cx,
        );
    }

    /// Sugestões do editor de scripts: depois de `env.`, `req.`, `res.` e `faker.`, e no começo
    /// de um nome de topo. Fora de texto e comentário.
    pub fn completion_script_changed(
        &mut self,
        request: usize,
        after: bool,
        editor: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) {
        let source = CompletionSource::Script { request, after };
        self.completion_refresh(&source, CompletionTarget::Editor(editor.clone()), false, cx);
    }

    /// Itens do trecho, filtrados pelo que foi digitado. Se o texto já é um item inteiro, a lista
    /// fecha, como nos nomes de cabeçalho: Enter então quebra a linha, salvo a pedido. Em `faker`,
    /// o item exato só fecha se não acrescentaria `()` e não houver outra chave com o mesmo começo.
    fn script_suggestions(
        &self,
        request: usize,
        text: &str,
        fragment: &script::ScriptFragment,
        after: bool,
        on_demand: bool,
        cx: &App,
    ) -> Vec<Suggestion> {
        let items: Vec<Suggestion> = if fragment.scope == script::ScriptScope::Env {
            self.variable_suggestions(VariableTarget::Request(request), "", cx)
        } else {
            script::static_items(fragment.scope, after)
                .into_iter()
                .map(|item| Suggestion {
                    label: item.label,
                    value: Some(item.detail.to_owned()),
                    origin: None,
                })
                .collect()
        };
        script::listed(items, text, fragment, on_demand, |item| item.label.as_str())
    }

    pub fn completion_auth_changed(
        &mut self,
        target: TabKey,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        if let Some(source) = auth_source(target) {
            self.completion_input_changed(&source, input, cx);
        }
    }

    /// Campo de uma linha que muda: refaz a lista da fonte dele. Os campos das linhas de pares
    /// usam esta função, com a fonte que a coluna tem.
    pub fn completion_input_changed(
        &mut self,
        source: &CompletionSource,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        self.completion_refresh(source, CompletionTarget::Input(input.clone()), false, cx);
    }

    /// Ctrl+Espaço: refaz a lista do campo com foco, como uma mudança faria, sem alterar o texto.
    /// Com seleção a lista ficaria escondida, então nesse caso só consome a tecla.
    fn completion_open_requested(
        &mut self,
        source: Option<&CompletionSource>,
        target: &CompletionTarget,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = source else {
            return;
        };
        if !target.selected_range(cx).is_empty() {
            return;
        }
        self.completion_refresh(source, target.clone(), true, cx);
    }

    /// O único caminho que calcula as sugestões de um campo. A mudança de texto chama com
    /// `on_demand` falso; Ctrl+Espaço, com verdadeiro, que dispensa as regras de fechar a lista.
    fn completion_refresh(
        &mut self,
        source: &CompletionSource,
        target: CompletionTarget,
        on_demand: bool,
        cx: &mut Context<Self>,
    ) {
        match source {
            CompletionSource::Variables(scope) => {
                self.completion_variables_from(*scope, target, cx)
            }
            CompletionSource::HeaderKey { target: owner } => {
                self.completion_header_from(*owner, target, None, on_demand, cx);
            }
            CompletionSource::HeaderValue { target: owner, key } => {
                self.completion_header_from(*owner, target, Some(key), on_demand, cx);
            }
            CompletionSource::Script { request, after } => {
                let (text, cursor) = (target.value(cx), target.cursor(cx));
                // A escolha anterior não vale para um pedido: o eco dela não deve impedir a lista.
                if on_demand {
                    self.completion.accepted = None;
                } else if is_echo(
                    &mut self.completion.accepted,
                    target.entity_id(),
                    &text,
                    cursor,
                ) {
                    self.completion.dismiss();
                    return;
                }
                let suggestions = script::fragment(&text, cursor, *after, on_demand)
                    .map(|fragment| {
                        self.script_suggestions(*request, &text, &fragment, *after, on_demand, cx)
                    })
                    .unwrap_or_default();
                self.set_completion(
                    target,
                    CompletionKind::Script {
                        after: *after,
                        on_demand,
                    },
                    suggestions,
                    cx,
                );
            }
        }
    }

    /// Cabeçalho: `{{` abre as variáveis; sem ele, a chave mostra os nomes e o valor, os valores
    /// que o nome da chave tem.
    fn completion_header_from(
        &mut self,
        owner: VariableTarget,
        target: CompletionTarget,
        key: Option<&Entity<InputState>>,
        on_demand: bool,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor) = (target.value(cx), target.cursor(cx));
        if let Some(fragment) = variable_fragment(&text, cursor) {
            let suggestions = self.variable_suggestions(owner, &fragment.query, cx);
            self.set_completion(target, CompletionKind::Variable, suggestions, cx);
            return;
        }
        let suggestions = match key {
            None => header_suggestions(&HEADER_NAMES, &text, on_demand),
            Some(key) => {
                let key_text = key.read(cx).value().to_string();
                header_suggestions(header_options(&key_text), &text, on_demand)
            }
        };
        self.set_completion(target, CompletionKind::Text, suggestions, cx);
    }

    pub fn completion_view(&self, window: &Window, cx: &Context<Self>) -> Option<Deferred> {
        let open = self.completion.open.as_ref()?;
        if !open.current(cx) {
            return None;
        }
        let bounds = open.target.bounds(cx);
        if bounds.size.width <= px(0.) {
            return None;
        }
        let width = px(360.).min((window.viewport_size().width - px(16.)).max(px(200.)));
        let is_variable = matches!(
            open.kind,
            CompletionKind::Variable | CompletionKind::Script { .. }
        );
        let gap = px(4.);
        let max_height = px(236.);
        let content_height = px(30. * open.suggestions.len() as f32) + px(12.);
        let available_below = window.viewport_size().height - bounds.bottom() - gap;
        let available_above = bounds.top() - gap;
        let (anchor, target_corner, offset_y, height_limit) =
            if content_height.min(max_height) <= available_below {
                (Anchor::TopLeft, Anchor::BottomLeft, gap, max_height)
            } else {
                (
                    Anchor::BottomLeft,
                    Anchor::TopLeft,
                    -gap,
                    max_height.min(available_above.max(px(0.))),
                )
            };
        let input_id = open.target.entity_id();
        let rows = open
            .suggestions
            .iter()
            .enumerate()
            .map(|(index, suggestion)| {
                let selected = index == open.selected;
                let label = suggestion.label.clone();
                let value = suggestion.value.clone();
                let origin = suggestion.origin.clone();
                let mut row = div()
                    .id(("completion-item", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(30.))
                    .flex_none()
                    .px_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(rgb(BG_SELECTED)))
                    .hover(|style| style.bg(rgb(BG_ROW_HOVER)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.completion_pick(input_id, index, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(MONO)
                            .text_color(rgb(if is_variable { ACCENT_TEXT } else { TEXT }))
                            .child(label),
                    );
                if let Some(value) = value {
                    row = row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO)
                            .text_color(rgb(TEXT_MUTED))
                            .child(value),
                    );
                } else {
                    row = row.child(div().flex_1());
                }
                if let Some(origin) = origin {
                    row = row.child(
                        div()
                            .flex_none()
                            .max_w(px(130.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(rgb(TEXT_SUBTLE))
                            .child(origin),
                    );
                }
                row
            });
        let popup = div()
            .id("completion-list")
            .role(Role::Menu)
            .aria_label("Sugestões")
            .occlude()
            .w(width)
            .max_h(height_limit)
            .overflow_y_scroll()
            .track_scroll(&self.completion.scroll)
            .p(px(4.))
            .rounded(px(8.))
            .bg(rgb(BG_RAISED))
            .border_1()
            .border_color(rgb(BORDER_STRONG))
            .shadow(vec![BoxShadow {
                color: Hsla::from(rgb(POPOVER_SHADOW)).opacity(0.45),
                offset: point(px(0.), px(8.)),
                blur_radius: px(24.),
                spread_radius: px(0.),
                inset: false,
            }])
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.completion_dismiss(cx)))
            .children(rows);
        let anchored = anchored()
            .anchor(anchor)
            .attach(bounds, target_corner)
            .offset(point(px(0.), offset_y))
            .snap_to_window()
            .child(popup);
        Some(deferred(anchored).with_priority(100))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ACCEPT_VALUES, HEADER_NAMES, Suggestion, apply_variable, apply_variable_in_editor,
        filter_items, filter_strs, header_options, header_suggestions, is_echo, matches_query,
        variable_fragment, variable_fragment_in_editor,
    };

    fn labels(items: Vec<Suggestion>) -> Vec<String> {
        items.into_iter().map(|item| item.label).collect()
    }

    #[test]
    fn cabecalho_a_pedido_mostra_nomes_mesmo_com_texto_vazio_ou_completo() {
        // Sem pedido, a lista some com o texto vazio ou com o nome completo.
        assert!(header_suggestions(&HEADER_NAMES, "", false).is_empty());
        assert!(header_suggestions(&HEADER_NAMES, "Accept", false).is_empty());
        // A pedido, vazio mostra todos e o nome completo mostra os que combinam, sem diferenciar
        // maiúsculas.
        assert_eq!(
            labels(header_suggestions(&HEADER_NAMES, "", true)).len(),
            HEADER_NAMES.len()
        );
        assert_eq!(
            labels(header_suggestions(&HEADER_NAMES, "accept", true)),
            ["Accept", "Accept-Encoding", "Accept-Language"]
        );
    }

    #[test]
    fn eco_da_escolha_so_vale_para_o_mesmo_alvo_texto_e_cursor() {
        let saved = || Some((1u8, "env.token".to_owned(), 9));
        assert!(is_echo(&mut saved(), 1, "env.token", 9));
        // Outro editor, outro texto ou outro cursor não é o eco.
        assert!(!is_echo(&mut saved(), 2, "env.token", 9));
        assert!(!is_echo(&mut saved(), 1, "env.tokenx", 10));
        assert!(!is_echo(&mut saved(), 1, "env.token", 8));
        // O eco pode repetir; uma mudança diferente gasta a escolha, e a igual depois já não é eco.
        let mut accepted = saved();
        assert!(is_echo(&mut accepted, 1, "env.token", 9));
        assert!(is_echo(&mut accepted, 1, "env.token", 9));
        assert!(!is_echo(&mut accepted, 1, "env.tok", 7));
        assert!(accepted.is_none());
        assert!(!is_echo(&mut accepted, 1, "env.token", 9));
    }

    #[test]
    fn finds_the_open_fragment_at_the_cursor_with_before_after_text() {
        let text = "https://exemplo/usuário/{{ba}}/contas/42";
        let cursor = text.find("ba}}").unwrap() + 2;
        let fragment = variable_fragment(text, cursor).unwrap();
        assert_eq!(fragment.start, text.find("{{").unwrap());
        assert_eq!(fragment.end, text.find("}}").unwrap() + 2);
        assert_eq!(fragment.query, "ba");

        let without_close = "{{baseUrl}}/usuário/{{co";
        let cursor = without_close.len();
        let fragment = variable_fragment(without_close, cursor).unwrap();
        assert_eq!(fragment.query, "co");
        assert_eq!(fragment.end, cursor);
    }

    #[test]
    fn closed_reference_or_text_without_open_braces_is_not_a_fragment() {
        let text = "{{baseUrl}}/contas/42";
        assert!(variable_fragment(text, text.len()).is_none());
        assert!(variable_fragment("sem chaves", 5).is_none());
        let inside = text.find("se").unwrap();
        assert_eq!(variable_fragment(text, inside).unwrap().query, "ba");
    }

    #[test]
    fn only_absorbs_closing_braces_that_complete_a_valid_variable_name() {
        // O `}}` do JSON não é o fechamento de uma variável: apagar até ele comeria o resto.
        let url = r#"https://x/{{/contas?f={"a":{"b":1}}"#;
        let cursor = url.find("{{").unwrap() + 2;
        let fragment = variable_fragment(url, cursor).unwrap();
        assert_eq!(fragment.end, cursor);
        let edit = apply_variable(url, cursor, "base").unwrap();
        assert_eq!(edit.text, r#"https://x/{{base}}/contas?f={"a":{"b":1}}"#);

        // `{{ba|se}}` pode ser o nome "base": absorve o fechamento que já está depois.
        let partial = "{{base}}";
        let cursor = "{{ba".len();
        let fragment = variable_fragment(partial, cursor).unwrap();
        assert_eq!(fragment.end, partial.len());
        assert_eq!(fragment.query, "ba");
        let edit = apply_variable(partial, cursor, "baseUrl").unwrap();
        assert_eq!(edit.text, "{{baseUrl}}");
    }

    #[test]
    fn empty_name_before_close_braces_is_replaced_not_duplicated() {
        // Cursor logo depois do `{{`, com `}}` já escrito (ou com espaços antes dele).
        let cases = [
            ("{{}}", 2, "{{base}}"),
            ("{{ }}", 3, "{{base}}"),
            ("{{}}/contas", 2, "{{base}}/contas"),
            ("{{  }}/contas", 4, "{{base}}/contas"),
        ];
        for (text, cursor, expected) in cases {
            let fragment = variable_fragment(text, cursor).unwrap();
            assert_eq!(fragment.end, text.find("}}").unwrap() + 2, "{text}");
            assert_eq!(fragment.query, "", "{text}");
            let edit = apply_variable(text, cursor, "base").unwrap();
            assert_eq!(edit.text, expected, "{text}");
            assert_eq!(edit.cursor, "{{base}}".len(), "{text}");
        }
    }

    #[test]
    fn filters_without_case_and_keeps_accents() {
        let names = vec!["Content-Type", "Cookie", "Usuário", "conteúdo"];
        assert_eq!(
            filter_items(&names, "CON", |name| name),
            vec!["Content-Type", "conteúdo"]
        );
        assert!(matches_query("Usuário", "usuár"));
        assert_eq!(
            filter_strs(&["Accept", "Content-Type", "Cookie"], "con"),
            vec!["Content-Type"]
        );
    }

    #[test]
    fn inserts_complete_reference_without_duplicating_braces_or_losing_surroundings() {
        let before = "https://api/usuário/{{ba}}/contas/42";
        let cursor = before.find("ba}}").unwrap() + 2;
        let edit = apply_variable(before, cursor, "baseUrl").unwrap();
        assert_eq!(edit.text, "https://api/usuário/{{baseUrl}}/contas/42");
        assert_eq!(edit.cursor, "https://api/usuário/{{baseUrl}}".len());
        assert_eq!(&before[edit.range.clone()], "{{ba}}");

        let open = "https://api/{{/contas/42";
        let cursor = open.find("{{").unwrap() + 2;
        let edit = apply_variable(open, cursor, "baseUrl").unwrap();
        assert_eq!(edit.text, "https://api/{{baseUrl}}/contas/42");
        assert_eq!(edit.cursor, "https://api/{{baseUrl}}".len());

        // Outra referência fechada depois do cursor não é engolida.
        let tail = "{{ba e {{outra}}/contas";
        let cursor = tail.find("ba").unwrap() + 2;
        let edit = apply_variable(tail, cursor, "baseUrl").unwrap();
        assert_eq!(edit.text, "{{baseUrl}} e {{outra}}/contas");
    }

    #[test]
    fn editor_variable_selection_preserves_json_closers() {
        let cases = [
            (r#"{"a":{"b":{{}}"#, r#"{"a":{"b":{{nome}}}}"#),
            (r#"{"a":{"b":[{{,2]}}"#, r#"{"a":{"b":[{{nome}},2]}}"#),
            (
                r#"{"nome": {{, "idade": 42}"#,
                r#"{"nome": {{nome}}, "idade": 42}"#,
            ),
            (
                r#"{"nome": {{}}, "idade": 42}"#,
                r#"{"nome": {{nome}}, "idade": 42}"#,
            ),
            (r#"{"a":{"b":{{}}}}"#, r#"{"a":{"b":{{nome}}}}"#),
            ("{{}}", "{{nome}}"),
            ("{{nome}}", "{{nome}}"),
        ];
        for (text, expected) in cases {
            let cursor = if text == "{{nome}}" {
                text.find("no").unwrap() + 2
            } else {
                text.find("{{").unwrap() + 2
            };
            let fragment = variable_fragment_in_editor(text, cursor).unwrap();
            assert_eq!(
                fragment.query,
                if text == "{{nome}}" { "no" } else { "" },
                "{text}"
            );
            let edit = apply_variable_in_editor(text, cursor, "nome").unwrap();
            assert_eq!(edit.text, expected, "{text}");
        }
    }

    #[test]
    fn editor_variable_outside_string_with_colon_reuses_its_close_braces() {
        let text = r#"{"a": {{api:url}}}"#;
        let cursor = text.find("api:url").unwrap() + 2;
        let fragment = variable_fragment_in_editor(text, cursor).unwrap();
        assert_eq!(fragment.query, "ap");
        let edit = apply_variable_in_editor(text, cursor, "nome").unwrap();
        assert_eq!(edit.text, r#"{"a": {{nome}}}"#);
        assert_eq!(edit.cursor, r#"{"a": {{nome}}"#.len());
    }

    #[test]
    fn editor_variable_inside_json_string_reuses_its_close_braces() {
        let cases = [
            (
                r#"{"url": "{{host}}""#,
                "ho",
                "host",
                r#"{"url": "{{host}}""#,
            ),
            (
                r#"{"a":"{{api:url}}"}"#,
                "ap",
                "nome",
                r#"{"a":"{{nome}}"}"#,
            ),
            (
                r#"{"texto": "disse \"oi\" {{host}}""#,
                "ho",
                "host",
                r#"{"texto": "disse \"oi\" {{host}}""#,
            ),
            (
                r#"{"a":{"b":"{{"}}"#,
                "",
                "nome",
                r#"{"a":{"b":"{{nome}}"}}"#,
            ),
        ];
        for (text, typed, name, expected) in cases {
            let cursor = if typed.is_empty() {
                text.find("{{").unwrap() + 2
            } else {
                text.find(typed).unwrap() + typed.len()
            };
            let edit = apply_variable_in_editor(text, cursor, name).unwrap();
            assert_eq!(edit.text, expected, "{text}");
        }
    }

    #[test]
    fn one_line_fields_keep_reusing_the_closing_braces() {
        // Fora do editor de corpo, nada muda: o próximo `}}` ainda é reaproveitado.
        let text = r#"{"a":{"b":{{}}"#;
        let cursor = text.find("{{").unwrap() + 2;
        let edit = apply_variable(text, cursor, "nome").unwrap();
        assert_eq!(edit.text, r#"{"a":{"b":{{nome}}"#);

        let footer = "{{nome}}";
        let cursor = footer.find("no").unwrap() + 2;
        let edit = apply_variable(footer, cursor, "nome").unwrap();
        assert_eq!(edit.text, "{{nome}}");
        let fragment = variable_fragment(footer, cursor).unwrap();
        assert_eq!(fragment.end, footer.len());
    }

    #[test]
    fn header_names_and_options_are_known_without_case() {
        assert_eq!(header_options("accept"), &ACCEPT_VALUES);
        assert!(header_options("Content-Type").contains(&"application/json; charset=utf-8"));
        assert!(header_options("Authorization").is_empty());
    }
}
