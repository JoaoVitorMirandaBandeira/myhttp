//! Sugestões pequenas para campos de uma linha: variáveis `{{nome}}`, nomes de
//! cabeçalho e valores comuns de `Accept` e `Content-Type`.

use gpui_kit::{
    component::input::{Enter, Escape, IndentInline, InputState, MoveDown, MoveUp},
    prelude::*,
    *,
};

use crate::{
    TabKey, Workbench,
    store::{NodeRef, Scopes, UsedVariable, new_request},
    theme::*,
};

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

/// Acha o `{{` aberto mais próximo antes do cursor. Um `}}` entre ele e o cursor já
/// fechou a referência.
pub fn variable_fragment(text: &str, cursor: usize) -> Option<VariableFragment> {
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
        Some(close) if !tail[..close].contains("{{") => cursor + close + 2,
        _ => cursor,
    };
    Some(VariableFragment {
        start,
        end,
        query: typed.trim().to_owned(),
    })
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

pub fn apply_variable(text: &str, cursor: usize, name: &str) -> Option<VariableEdit> {
    let fragment = variable_fragment(text, cursor)?;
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

fn header_suggestions(options: &[&str], query: &str) -> Vec<Suggestion> {
    let query = query.trim();
    if query.is_empty()
        || options
            .iter()
            .any(|option| option.eq_ignore_ascii_case(query))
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
}

struct OpenCompletion {
    input: Entity<InputState>,
    kind: CompletionKind,
    suggestions: Vec<Suggestion>,
    selected: usize,
}

#[derive(Default)]
pub struct CompletionState {
    open: Option<OpenCompletion>,
    scroll: ScrollHandle,
}

impl CompletionState {
    fn is_open_for(&self, id: EntityId) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| open.input.entity_id() == id)
    }

    pub fn dismiss(&mut self) {
        self.open = None;
    }
}

#[derive(Clone, Copy)]
enum VariableTarget {
    Request(usize),
    Scope(usize),
}

pub fn input_with_completion<E: IntoElement + 'static>(
    state: &Entity<InputState>,
    cx: &Context<Workbench>,
    child: E,
) -> Div {
    let id = state.entity_id();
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

    fn variable_suggestions(&self, target: VariableTarget, cx: &App) -> Vec<Suggestion> {
        let scopes = match target {
            VariableTarget::Request(id) => self.request_scopes(id, cx),
            VariableTarget::Scope(id) => self.scope_scopes(id, cx),
        };
        let Some(scopes) = scopes else {
            return Vec::new();
        };
        scopes
            .available()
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
        input: &Entity<InputState>,
        kind: CompletionKind,
        suggestions: Vec<Suggestion>,
        cx: &mut Context<Self>,
    ) {
        if suggestions.is_empty() {
            if self.completion.is_open_for(input.entity_id()) {
                self.completion.open = None;
                cx.notify();
            }
            return;
        }
        self.completion.open = Some(OpenCompletion {
            input: input.clone(),
            kind,
            suggestions,
            selected: 0,
        });
        self.completion.scroll.scroll_to_item(0);
        cx.notify();
    }

    pub fn completion_blurred(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
        if self.completion.is_open_for(input.entity_id()) {
            self.completion.open = None;
            cx.notify();
        }
    }

    fn completion_close_for(&mut self, id: EntityId, cx: &mut Context<Self>) -> bool {
        if self.completion.is_open_for(id) {
            self.completion.open = None;
            cx.notify();
            true
        } else {
            false
        }
    }

    fn completion_move(&mut self, id: EntityId, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.completion.open.as_mut() else {
            return false;
        };
        if open.input.entity_id() != id {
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
        if open.input.entity_id() != id {
            return false;
        }
        let input = open.input.clone();
        let kind = open.kind;
        let Some(suggestion) = open.suggestions.get(open.selected).cloned() else {
            self.completion.open = None;
            cx.notify();
            return true;
        };
        self.completion.open = None;
        let text = input.read(cx).value().to_string();
        let cursor = input.read(cx).cursor();
        match kind {
            CompletionKind::Variable => {
                if let Some(edit) = apply_variable(&text, cursor, &suggestion.label) {
                    let inserted = format!("{}{}{}", "{{", suggestion.label, "}}");
                    input.update(cx, |state, cx| {
                        state.set_selected_range(edit.range.clone(), cx);
                        state.replace(inserted, window, cx);
                        state.set_selected_range(edit.cursor..edit.cursor, cx);
                    });
                }
            }
            CompletionKind::Text => {
                let len = text.len();
                let label = suggestion.label.clone();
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
        if open.input.entity_id() != id || index >= open.suggestions.len() {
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
        target: VariableTarget,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor) = {
            let state = input.read(cx);
            (state.value().to_string(), state.cursor())
        };
        let Some(fragment) = variable_fragment(&text, cursor) else {
            if self.completion.is_open_for(input.entity_id()) {
                self.completion.open = None;
                cx.notify();
            }
            return;
        };
        let all = self.variable_suggestions(target, cx);
        let filtered = filter_items(&all, &fragment.query, |item| &item.label);
        self.set_completion(input, CompletionKind::Variable, filtered, cx);
    }

    pub fn completion_variables_changed(
        &mut self,
        request: usize,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        self.completion_variables_from(VariableTarget::Request(request), input, cx);
    }

    pub fn completion_auth_changed(
        &mut self,
        target: TabKey,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        let target = match target {
            TabKey::Request(id) => VariableTarget::Request(id),
            TabKey::Scope(id) => VariableTarget::Scope(id),
            TabKey::Environment(_) | TabKey::Network => return,
        };
        self.completion_variables_from(target, input, cx);
    }

    pub fn completion_header_key_changed(
        &mut self,
        request: usize,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor) = {
            let state = input.read(cx);
            (state.value().to_string(), state.cursor())
        };
        if let Some(fragment) = variable_fragment(&text, cursor) {
            let all = self.variable_suggestions(VariableTarget::Request(request), cx);
            let filtered = filter_items(&all, &fragment.query, |item| &item.label);
            self.set_completion(input, CompletionKind::Variable, filtered, cx);
            return;
        }
        let query = text.trim();
        let suggestions = if query.is_empty()
            || HEADER_NAMES
                .iter()
                .any(|name| name.eq_ignore_ascii_case(query))
        {
            Vec::new()
        } else {
            filter_strs(&HEADER_NAMES, query)
                .into_iter()
                .map(|label| Suggestion {
                    label: label.to_owned(),
                    value: None,
                    origin: None,
                })
                .collect()
        };
        self.set_completion(input, CompletionKind::Text, suggestions, cx);
    }

    pub fn completion_header_value_changed(
        &mut self,
        request: usize,
        input: &Entity<InputState>,
        key: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor) = {
            let state = input.read(cx);
            (state.value().to_string(), state.cursor())
        };
        if let Some(fragment) = variable_fragment(&text, cursor) {
            let all = self.variable_suggestions(VariableTarget::Request(request), cx);
            let filtered = filter_items(&all, &fragment.query, |item| &item.label);
            self.set_completion(input, CompletionKind::Variable, filtered, cx);
            return;
        }
        let key_text = key.read(cx).value().to_string();
        let options = header_options(&key_text);
        let suggestions = header_suggestions(options, &text);
        self.set_completion(input, CompletionKind::Text, suggestions, cx);
    }

    pub fn completion_view(&self, window: &Window, cx: &Context<Self>) -> Option<Deferred> {
        let open = self.completion.open.as_ref()?;
        let bounds = open.input.read(cx).input_bounds();
        if bounds.size.width <= px(0.) {
            return None;
        }
        let width = px(360.).min((window.viewport_size().width - px(16.)).max(px(200.)));
        let is_variable = open.kind == CompletionKind::Variable;
        let input_id = open.input.entity_id();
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
            .max_h(px(236.))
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
            .attach(bounds, Anchor::BottomLeft)
            .offset(point(px(0.), px(4.)))
            .snap_to_window()
            .child(popup);
        Some(deferred(anchored).with_priority(100))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ACCEPT_VALUES, apply_variable, filter_items, filter_strs, header_options, matches_query,
        variable_fragment,
    };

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
    fn header_names_and_options_are_known_without_case() {
        assert_eq!(header_options("accept"), &ACCEPT_VALUES);
        assert!(header_options("Content-Type").contains(&"application/json; charset=utf-8"));
        assert!(header_options("Authorization").is_empty());
    }
}
