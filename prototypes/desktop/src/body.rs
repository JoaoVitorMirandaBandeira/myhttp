use std::path::Path;

use gpui_kit::{
    component::{
        input::{Editor, EditorState, GutterStyle, InputEvent, TabSize},
        radio::Radio,
        select::{Select, SelectEvent},
    },
    prelude::*,
    *,
};

use crate::{
    Choice, ChoiceState, Workbench, action, choice,
    completion::{CompletionSource, VariableTarget, editor_with_completion},
    environments::pending_message,
    json_format::{apply_format, diagnose_json, format_pasted_json, missing_json_variables},
    pairs::{PairEditor, PairKind},
    store::Form,
    theme::*,
    upload::{MultipartEditor, render_file_body},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    None,
    FormData,
    UrlEncoded,
    Raw,
    Binary,
    GraphQl,
}

impl BodyKind {
    const ALL: [Self; 6] = [
        Self::None,
        Self::FormData,
        Self::UrlEncoded,
        Self::Raw,
        Self::Binary,
        Self::GraphQl,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Nenhum",
            Self::FormData => "Multipart",
            Self::UrlEncoded => "x-www-form-urlencoded",
            Self::Raw => "raw",
            Self::Binary => "Arquivo",
            Self::GraphQl => "GraphQL",
        }
    }
}

const FORMATS: [(&str, &str, &str, &str); 5] = [
    (
        "JSON",
        "json",
        "application/json",
        "{ \"chave\": \"valor\" }",
    ),
    ("Texto", "text", "text/plain", "Texto livre"),
    ("XML", "xml", "application/xml", "<raiz></raiz>"),
    ("HTML", "html", "text/html", "<p>Olá</p>"),
    (
        "JavaScript",
        "javascript",
        "application/javascript",
        "const x = 1;",
    ),
];

pub struct BodyDraft {
    pub kind: BodyKind,
    pub raw: Entity<EditorState>,
    pub multipart: MultipartEditor,
    pub urlencoded: PairEditor,
    pub raw_format: usize,
    raw_select: ChoiceState,
    raw_format_error: Option<String>,
    binary: String,
    gql_query: Entity<EditorState>,
    gql_variables: Entity<EditorState>,
    gql_format_error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// Editor de código do corpo e dos scripts: indentação de 4 espaços, sem dobras. Os números de
/// linha são opcionais; o corpo não os mostra.
pub fn code_editor(
    value: &str,
    hint: &str,
    language: &'static str,
    line_numbers: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Entity<EditorState> {
    cx.new(|cx| {
        EditorState::new(window, cx)
            .language(language)
            .tab_size(TabSize {
                tab_size: 4,
                hard_tabs: false,
            })
            .line_number(line_numbers)
            .folding(false)
            .indent_guides(false)
            .active_line_only_when_focused(true)
            .placeholder(hint)
            .default_value(value.to_owned())
    })
}

impl BodyDraft {
    pub fn new(id: usize, loaded: &Form, window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let raw_format = loaded.raw_format;
        let raw = code_editor(
            &loaded.raw,
            FORMATS[raw_format].3,
            FORMATS[raw_format].1,
            false,
            window,
            cx,
        );
        let gql_query = code_editor(&loaded.graphql_query, "", "graphql", false, window, cx);
        let gql_variables = code_editor(&loaded.graphql_variables, "", "json", false, window, cx);
        let raw_select = choice(&FORMATS.map(|format| format.0), raw_format, window, cx);
        let mut subscriptions = vec![
            cx.subscribe_in(
                &raw,
                window,
                move |this, editor, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.drafts[id].body.raw_format_error = None;
                        this.touch(id, cx);
                        this.completion_editor_variables_changed(id, editor, cx);
                        this.completion_refresh_anchor_after_paint(editor, window, cx);
                    }
                    InputEvent::Blur => this.completion_editor_blurred(editor, cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &gql_query,
                window,
                move |this, editor, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.touch(id, cx);
                        this.completion_editor_variables_changed(id, editor, cx);
                        this.completion_refresh_anchor_after_paint(editor, window, cx);
                    }
                    InputEvent::Blur => this.completion_editor_blurred(editor, cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &gql_variables,
                window,
                move |this, editor, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.drafts[id].body.gql_format_error = None;
                        this.touch(id, cx);
                        this.completion_editor_variables_changed(id, editor, cx);
                        this.completion_refresh_anchor_after_paint(editor, window, cx);
                    }
                    InputEvent::Blur => this.completion_editor_blurred(editor, cx),
                    _ => {}
                },
            ),
        ];
        subscriptions.push(cx.subscribe_in(
            &raw_select,
            window,
            move |this, _, event: &SelectEvent<Choice>, window, cx| {
                if let SelectEvent::Confirm(Some(format)) = event
                    && let Some(i) = FORMATS.iter().position(|f| f.0 == *format)
                {
                    let draft = &mut this.drafts[id];
                    draft.body.raw_format = i;
                    draft.body.raw_format_error = None;
                    draft.body.raw.update(cx, |input, cx| {
                        input.set_placeholder(FORMATS[i].3, window, cx);
                        input.set_highlighter(FORMATS[i].1, cx);
                    });
                    this.touch(id, cx);
                }
            },
        ));
        Self {
            kind: loaded.body_kind,
            raw,
            raw_format,
            raw_select,
            raw_format_error: None,
            gql_query,
            gql_variables,
            gql_format_error: None,
            binary: loaded.file_path.clone(),
            multipart: MultipartEditor::new(id, &loaded.multipart, window, cx),
            urlencoded: PairEditor::new(
                VariableTarget::Request(id),
                PairKind::UrlEncoded,
                &loaded.urlencoded,
                window,
                cx,
            ),
            _subscriptions: subscriptions,
        }
    }

    pub fn binary_path(&self) -> &str {
        &self.binary
    }

    pub fn set_binary_path(&mut self, path: String) {
        self.binary = path;
    }

    pub fn preferred_height(&self) -> f32 {
        match self.kind {
            BodyKind::None => 130.,
            BodyKind::FormData => self.multipart.preferred_height(),
            BodyKind::UrlEncoded => self.urlencoded.preferred_height(),
            BodyKind::Raw | BodyKind::GraphQl => 250.,
            BodyKind::Binary => 184.,
        }
    }

    /// O campo de texto ocupa a altura que sobra no painel (raw e GraphQL).
    pub fn fills_height(&self) -> bool {
        matches!(self.kind, BodyKind::Raw | BodyKind::GraphQl)
    }

    /// Há algo em um editor de corpo que o `Form` da aba não leva.
    pub fn has_hidden_content(&self, cx: &App) -> bool {
        let has_rows =
            |editor: &PairEditor| editor.snapshot(cx).is_none_or(|rows| !rows.is_empty());
        // Com o tipo GraphQL, a consulta e as variáveis vão para o `Form`; em outro tipo, não.
        let has_graphql = self.kind != BodyKind::GraphQl
            && (!self.gql_query.read(cx).value().is_empty()
                || !matches!(self.gql_variables.read(cx).value().trim(), "" | "{}"));
        !self.binary.is_empty()
            || self
                .multipart
                .snapshot(cx)
                .iter()
                .any(|row| !(row.name.is_empty() && row.value.is_empty() && row.path.is_empty()))
            || has_rows(&self.urlencoded)
            || has_graphql
    }

    /// Consulta e variáveis GraphQL como estão nos editores, para o `Form`.
    pub fn graphql_text(&self, cx: &App) -> (String, String) {
        (
            self.gql_query.read(cx).value().to_string(),
            self.gql_variables.read(cx).value().to_string(),
        )
    }

    fn automatic_content_type(&self) -> Option<&'static str> {
        match self.kind {
            BodyKind::None | BodyKind::Binary => None,
            BodyKind::FormData => Some("multipart/form-data"),
            BodyKind::UrlEncoded => Some("application/x-www-form-urlencoded"),
            BodyKind::Raw => Some(FORMATS[self.raw_format].2),
            BodyKind::GraphQl => Some("application/json"),
        }
    }
}

impl Workbench {
    fn format_body_json(
        &mut self,
        request: usize,
        graphql: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = &mut self.drafts[request];
        let editor = if graphql {
            draft.body.gql_variables.clone()
        } else {
            draft.body.raw.clone()
        };
        let current = editor.read(cx).value();
        let mut formatted_text = false;
        match apply_format(&current) {
            Ok(Some(formatted)) => {
                if graphql {
                    draft.body.gql_format_error = None;
                } else {
                    draft.body.raw_format_error = None;
                }
                formatted_text = true;
                editor.update(cx, |state, cx| state.replace_all(formatted, window, cx));
            }
            Ok(None) => {
                if graphql {
                    draft.body.gql_format_error = None;
                } else {
                    draft.body.raw_format_error = None;
                }
            }
            Err(error) => {
                let message = format!("Não foi possível formatar: {error}");
                if graphql {
                    draft.body.gql_format_error = Some(message);
                } else {
                    draft.body.raw_format_error = Some(message);
                }
            }
        }
        if formatted_text {
            self.touch(request, cx);
        }
        cx.notify();
    }

    pub fn body_editor(&self, window: &Window, cx: &Context<Self>) -> Div {
        let request = self.current_request().expect("aba de requisição");
        let draft = &self.drafts[request];
        let body = &draft.body;
        let variables = self.effective_values(request, cx);
        let environment_name = self.environment_name(cx);
        let content_type = body.automatic_content_type();
        let fill = body.fills_height();
        let controls = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_x(px(18.))
            .gap_y(px(4.))
            .mb_3()
            .children(BodyKind::ALL.into_iter().enumerate().map(|(i, kind)| {
                Radio::new(("body-type", i))
                    .label(kind.label())
                    .checked(body.kind == kind)
                    .text_color(rgb(if body.kind == kind { TEXT } else { TEXT_MUTED }))
                    .on_change(cx.listener(move |this, _, _, cx| {
                        this.drafts[request].body.kind = kind;
                        this.touch(request, cx);
                    }))
            }))
            .when(body.kind == BodyKind::Raw, |row| {
                row.child(
                    div().w(px(114.)).flex_none().child(
                        Select::new(&body.raw_select)
                            .w_full()
                            .h(px(26.))
                            .text_color(rgb(ACCENT_TEXT))
                            .accessibility_label("Formato do raw"),
                    ),
                )
                .when(body.raw_format == 0, |row| {
                    row.child(
                        action("format-raw-json")
                            .accessibility_label("Formatar JSON do corpo")
                            .h(px(26.))
                            .px(px(10.))
                            .border_1()
                            .border_color(rgb(BORDER_STRONG))
                            .text_size(px(12.))
                            .text_color(rgb(ACCENT_TEXT))
                            .child("Formatar")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.format_body_json(request, false, window, cx);
                            })),
                    )
                })
            })
            .when_some(content_type, |row, mime| {
                row.child(
                    div()
                        .ml_auto()
                        .flex_none()
                        .whitespace_nowrap()
                        .font_family(MONO)
                        .text_size(px(11.))
                        .text_color(rgb(TEXT_MUTED))
                        .child(format!("Content-Type: {mime}")),
                )
            });
        // A análise recebe as definições cruas vencedoras e resolve cada referência como o envio.
        let user_variables = self.user_values(request, cx);
        let validation = |editor: &Entity<EditorState>, label: &str| {
            diagnose_json(
                label,
                &editor.read(cx).value(),
                &user_variables,
                &environment_name,
            )
        };
        // Com script de antes e ambiente ativo, variável sem valor nos JSONs pode vir dele: o aviso
        // fica neutro e a análise de sintaxe espera, porque ela só se faz com as variáveis definidas.
        let script_defines = self.script_may_define(request, cx);
        let gql_pending = if script_defines {
            missing_json_variables(&body.gql_variables.read(cx).value(), &user_variables)
        } else {
            Vec::new()
        };
        let content = match body.kind {
            BodyKind::None => div()
                .py_2()
                .text_color(rgb(TEXT_MUTED))
                .child("Esta requisição não envia corpo."),
            BodyKind::FormData => body
                .multipart
                .render(&variables, script_defines, window, cx),
            BodyKind::UrlEncoded => body.urlencoded.render(window, cx),
            BodyKind::Raw => {
                let pending = if body.raw_format == 0 && script_defines {
                    missing_json_variables(&body.raw.read(cx).value(), &user_variables)
                } else {
                    Vec::new()
                };
                div()
                    .flex()
                    .flex_col()
                    .flex_grow(1.)
                    .flex_shrink_0()
                    .child(code_box(
                        "Corpo raw",
                        &body.raw,
                        body.raw_format == 0,
                        request,
                        cx,
                    ))
                    .when_some(
                        (body.raw_format == 0)
                            .then(|| body.raw_format_error.clone())
                            .flatten(),
                        |area, err| area.child(validation_error(err)),
                    )
                    .when_some(
                        (body.raw_format == 0 && pending.is_empty())
                            .then(|| validation(&body.raw, "JSON"))
                            .flatten(),
                        |area, err| area.child(validation_error(err)),
                    )
                    .when(!pending.is_empty(), |area| {
                        area.child(pending_note(&pending))
                    })
            }
            BodyKind::GraphQl => div()
                .flex()
                .flex_col()
                .flex_grow(1.)
                .flex_shrink_0()
                .child(
                    div()
                        .flex()
                        .flex_grow(1.)
                        .flex_shrink_0()
                        .gap_3()
                        .child(
                            div()
                                .flex_basis(px(0.))
                                .flex_grow(1.4)
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .h(px(22.))
                                        .text_color(rgb(TEXT_MUTED))
                                        .child("Query"),
                                )
                                .child(code_box("Query", &body.gql_query, false, request, cx)),
                        )
                        .child(
                            div()
                                .flex_basis(px(0.))
                                .flex_grow(1.)
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .h(px(22.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(rgb(TEXT_MUTED))
                                                .child("Variáveis GraphQL (JSON)"),
                                        )
                                        .child(
                                            action("format-gql-variables")
                                                .accessibility_label("Formatar variáveis GraphQL")
                                                .h(px(22.))
                                                .px_2()
                                                .flex_none()
                                                .border_1()
                                                .border_color(rgb(BORDER_STRONG))
                                                .text_size(px(12.))
                                                .text_color(rgb(ACCENT_TEXT))
                                                .child("Formatar")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.format_body_json(
                                                            request, true, window, cx,
                                                        );
                                                    },
                                                )),
                                        ),
                                )
                                .child(code_box(
                                    "Variáveis GraphQL (JSON)",
                                    &body.gql_variables,
                                    true,
                                    request,
                                    cx,
                                )),
                        ),
                )
                .when_some(body.gql_format_error.clone(), |area, err| {
                    area.child(validation_error(err))
                })
                .when_some(
                    gql_pending
                        .is_empty()
                        .then(|| validation(&body.gql_variables, "JSON das variáveis"))
                        .flatten(),
                    |area, err| area.child(validation_error(err)),
                )
                .when(!gql_pending.is_empty(), |area| {
                    area.child(pending_note(&gql_pending))
                }),
            BodyKind::Binary => {
                render_file_body(request, &body.binary, &variables, script_defines, cx)
            }
        };
        div()
            .when(fill, |root| {
                root.flex().flex_col().flex_grow(1.).flex_shrink_0()
            })
            .child(controls)
            .child(content)
    }
}

fn validation_error(error: String) -> Div {
    div()
        .mt(px(6.))
        .text_size(px(12.))
        .text_color(rgb(DANGER))
        .child(error)
}

/// Aviso neutro das variáveis que o script de antes pode definir; não é erro.
fn pending_note(pending: &[String]) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(TEXT_MUTED))
        .child(pending_message(pending))
}

/// Altura mínima do campo; abaixo dela o painel rola.
const CODE_BOX_MIN_HEIGHT: f32 = 100.;

/// Campo de código que ocupa a altura que sobra na coluna. O wrapper fica fora do fluxo
/// (absoluto), então o texto não vira altura mínima: o campo só tem o piso de 100 px.
fn code_box(
    label: &'static str,
    state: &Entity<EditorState>,
    format_paste: bool,
    request: usize,
    cx: &Context<Workbench>,
) -> Div {
    let source = CompletionSource::Variables(VariableTarget::Request(request));
    code_field(label, state, format_paste, false, Some(source), cx)
}

/// O campo de `code_box`, com os números de linha quando `line_numbers` for verdadeiro.
pub fn code_field(
    label: &'static str,
    state: &Entity<EditorState>,
    format_paste: bool,
    line_numbers: bool,
    source: Option<CompletionSource>,
    cx: &Context<Workbench>,
) -> Div {
    let gutter = if line_numbers {
        GutterStyle::default()
    } else {
        GutterStyle::default().with_gap(px(0.))
    };
    let mut input = Editor::new(state)
        .appearance(false)
        .gutter_style(gutter)
        .h(relative(1.))
        .w_full()
        .font_family(MONO)
        .text_color(rgb(TEXT))
        .text_size(px(CODE_SIZE))
        .line_height(px(CODE_LINE))
        .aria_label(label);
    if format_paste {
        let target = state.clone();
        input = input.on_paste(move |item, window, cx| {
            let Some(pasted) = item.text() else {
                return false;
            };
            let (current, selection) = {
                let state = target.read(cx);
                (state.value().to_string(), state.selected_range())
            };
            let Some(formatted) = format_pasted_json(&current, selection, &pasted) else {
                return false;
            };
            target.update(cx, |state, cx| state.replace_all(formatted, window, cx));
            true
        });
    }
    div()
        .relative()
        .flex_grow(1.)
        .min_h(px(CODE_BOX_MIN_HEIGHT))
        .rounded(px(8.))
        .bg(rgb(BG_FIELD))
        .border_1()
        .border_color(rgb(BORDER_STRONG))
        .child(
            editor_with_completion(state, source, cx, input)
                .absolute()
                .inset_0(),
        )
}

pub fn pick_file(
    cx: &mut Context<Workbench>,
    update: impl FnOnce(&mut Workbench, std::path::PathBuf, &mut Context<Workbench>) + 'static,
) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Selecionar arquivo".into()),
    });
    cx.spawn(async move |view, cx| {
        if let Ok(Ok(Some(mut paths))) = receiver.await
            && let Some(path) = paths.pop()
        {
            let _ = view.update(cx, |this, cx| update(this, path, cx));
        }
    })
    .detach();
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn size_label(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.).replace('.', ",")
    }
}
