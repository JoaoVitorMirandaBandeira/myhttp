use std::{
    cell::Cell,
    collections::HashMap,
    path::{Path, PathBuf},
};

use gpui_kit::{
    component::{
        input::{InputEvent, Textarea, TextareaState},
        radio::Radio,
        select::{Select, SelectEvent},
    },
    prelude::*,
    *,
};
use serde_json::{Value, json};

use crate::{
    Choice, ChoiceState, Icon, IconName, Workbench, action, choice,
    environments::resolve,
    pairs::{PairEditor, PairKind},
    theme::*,
};

#[derive(Clone, Copy, PartialEq, Eq)]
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
            Self::FormData => "form-data",
            Self::UrlEncoded => "x-www-form-urlencoded",
            Self::Raw => "raw",
            Self::Binary => "binary",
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
    pub raw: Entity<TextareaState>,
    pub form: PairEditor,
    pub urlencoded: PairEditor,
    raw_format: usize,
    raw_select: ChoiceState,
    binary: Option<PathBuf>,
    gql_query: Entity<TextareaState>,
    gql_variables: Entity<TextareaState>,
    heights: [Pixels; 3],
    _subscriptions: Vec<Subscription>,
}

impl BodyDraft {
    pub fn new(
        id: usize,
        sample: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let textarea = |value: &str, hint, window: &mut Window, cx: &mut Context<Workbench>| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(7)
                    .placeholder(hint)
                    .default_value(value.to_owned())
            })
        };
        let raw = textarea(sample.unwrap_or_default(), FORMATS[0].3, window, cx);
        let query = if sample.is_some() {
            "query {\n  conta(id: 42) {\n    titular\n  }\n}"
        } else {
            ""
        };
        let gql_query = textarea(query, "", window, cx);
        let gql_variables = textarea("{}", "", window, cx);
        let raw_select = choice(&FORMATS.map(|format| format.0), 0, window, cx);
        let mut subscriptions: Vec<_> = [&raw, &gql_query, &gql_variables]
            .into_iter()
            .map(|input| {
                cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.drafts[id].dirty = true;
                        cx.notify();
                    }
                })
            })
            .collect();
        subscriptions.push(cx.subscribe_in(
            &raw_select,
            window,
            move |this, _, event: &SelectEvent<Choice>, window, cx| {
                if let SelectEvent::Confirm(Some(format)) = event
                    && let Some(i) = FORMATS.iter().position(|f| f.0 == *format)
                {
                    let draft = &mut this.drafts[id];
                    draft.body.raw_format = i;
                    draft.body.raw.update(cx, |input, cx| {
                        input.set_placeholder(FORMATS[i].3, window, cx)
                    });
                    draft.dirty = true;
                    cx.notify();
                }
            },
        ));
        Self {
            kind: if sample.is_some_and(|body| !body.is_empty()) {
                BodyKind::Raw
            } else {
                BodyKind::None
            },
            raw,
            raw_format: 0,
            raw_select,
            gql_query,
            gql_variables,
            binary: None,
            form: PairEditor::new(id, PairKind::FormData, "", window, cx),
            urlencoded: PairEditor::new(id, PairKind::UrlEncoded, "", window, cx),
            heights: [px(150.); 3],
            _subscriptions: subscriptions,
        }
    }

    pub fn preferred_height(&self) -> f32 {
        match self.kind {
            BodyKind::None => 130.,
            BodyKind::FormData => self.form.preferred_height(),
            BodyKind::UrlEncoded => self.urlencoded.preferred_height(),
            BodyKind::Raw | BodyKind::GraphQl => 250.,
            BodyKind::Binary => 184.,
        }
    }

    fn automatic_content_type(&self) -> Option<&'static str> {
        match self.kind {
            BodyKind::None => None,
            BodyKind::FormData => Some("multipart/form-data"),
            BodyKind::UrlEncoded => Some("application/x-www-form-urlencoded"),
            BodyKind::Raw => Some(FORMATS[self.raw_format].2),
            BodyKind::Binary => Some("application/octet-stream"),
            BodyKind::GraphQl => Some("application/json"),
        }
    }

    pub fn content_type(&self, headers: &[(String, String)]) -> Option<&'static str> {
        if headers
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case("Content-Type"))
        {
            None
        } else {
            self.automatic_content_type()
        }
    }

    pub fn payload(
        &self,
        variables: &HashMap<SharedString, SharedString>,
        cx: &App,
    ) -> Result<Value, String> {
        let resolved =
            |state: &Entity<TextareaState>| resolve(&state.read(cx).value(), variables).text;
        match self.kind {
            BodyKind::None => Ok(json!({})),
            BodyKind::Raw if self.raw_format == 0 => {
                parse_json(&resolved(&self.raw)).map_err(|_| "JSON inválido no corpo".to_owned())
            }
            BodyKind::Raw => Err(format!(
                "A API demo espera JSON, recebeu {}",
                FORMATS[self.raw_format].1
            )),
            BodyKind::FormData | BodyKind::UrlEncoded => {
                let editor = if self.kind == BodyKind::FormData {
                    &self.form
                } else {
                    &self.urlencoded
                };
                Ok(Value::Object(
                    editor
                        .values(cx)
                        .into_iter()
                        .map(|(k, v)| {
                            (
                                resolve(&k, variables).text,
                                Value::String(resolve(&v, variables).text),
                            )
                        })
                        .collect(),
                ))
            }
            BodyKind::GraphQl => {
                let vars = parse_json(&resolved(&self.gql_variables))
                    .map_err(|err| format!("JSON das variáveis inválido: {err}"))?;
                Ok(json!({ "query": resolved(&self.gql_query), "variables": vars }))
            }
            BodyKind::Binary => Ok(Value::Null),
        }
    }
}

fn parse_json(value: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(if value.trim().is_empty() { "{}" } else { value })
}

impl Workbench {
    pub fn body_editor(&self, window: &Window, cx: &Context<Self>) -> Div {
        let request = self.current_request().expect("aba de requisição");
        let draft = &self.drafts[request];
        let body = &draft.body;
        let variables = self.variables(cx);
        let content_type = body.automatic_content_type();
        let controls = div()
            .flex()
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
                        let draft = &mut this.drafts[request];
                        draft.body.kind = kind;
                        draft.dirty = true;
                        cx.notify();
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
        let validation = |editor: &Entity<TextareaState>, label: &str| {
            let text = resolve(&editor.read(cx).value(), &variables).text;
            parse_json(&text)
                .err()
                .map(|err| format!("{label} inválido: {err}"))
        };
        let content = match body.kind {
            BodyKind::None => div()
                .py_2()
                .text_color(rgb(TEXT_MUTED))
                .child("Esta requisição não envia corpo."),
            BodyKind::FormData => body.form.render(window, cx),
            BodyKind::UrlEncoded => body.urlencoded.render(window, cx),
            BodyKind::Raw => div()
                .child(textarea(
                    request,
                    0,
                    "Corpo raw",
                    &body.raw,
                    body.heights[0],
                    cx,
                ))
                .when_some(
                    (body.raw_format == 0)
                        .then(|| validation(&body.raw, "JSON"))
                        .flatten(),
                    |area, err| area.child(validation_error(err)),
                ),
            BodyKind::GraphQl => div()
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .flex_basis(px(0.))
                                .flex_grow(1.4)
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(div().text_color(rgb(TEXT_MUTED)).child("Query"))
                                .child(textarea(
                                    request,
                                    1,
                                    "Query",
                                    &body.gql_query,
                                    body.heights[1],
                                    cx,
                                )),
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
                                        .text_color(rgb(TEXT_MUTED))
                                        .child("Variáveis GraphQL (JSON)"),
                                )
                                .child(textarea(
                                    request,
                                    2,
                                    "Variáveis GraphQL (JSON)",
                                    &body.gql_variables,
                                    body.heights[2],
                                    cx,
                                )),
                        ),
                )
                .when_some(
                    validation(&body.gql_variables, "JSON das variáveis"),
                    |area, err| area.child(validation_error(err)),
                ),
            BodyKind::Binary => {
                let (title, subtitle) = if let Some(path) = body.binary.as_deref() {
                    let size = path.metadata().map_or(0, |m| m.len());
                    (
                        file_name(path),
                        format!("{} · enviado como corpo bruto", size_label(size)),
                    )
                } else {
                    (
                        "Selecionar arquivo".to_owned(),
                        "O conteúdo do arquivo é enviado sem transformação.".to_owned(),
                    )
                };
                div().child(
                    action("binary-file")
                        .w_full()
                        .max_w(px(560.))
                        .justify_start()
                        .gap(px(14.))
                        .p(px(18.))
                        .rounded(px(8.))
                        .border_1()
                        .border_dashed()
                        .border_color(rgb(BORDER_STRONG))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(40.))
                                .flex_none()
                                .rounded(px(8.))
                                .bg(rgb(BG_RAISED))
                                .text_color(rgb(ACCENT_TEXT))
                                .child(Icon::new(IconName::File).size(px(18.))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_start()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .max_w_full()
                                        .truncate()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(TEXT))
                                        .child(title),
                                )
                                .child(div().text_size(px(12.)).child(subtitle)),
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            pick_file(cx, move |this, path, cx| {
                                let draft = &mut this.drafts[request];
                                draft.body.binary = Some(path);
                                draft.dirty = true;
                                cx.notify();
                            })
                        })),
                )
            }
        };
        div().child(controls).child(content)
    }
}

fn validation_error(error: String) -> Div {
    div()
        .mt(px(6.))
        .text_size(px(12.))
        .text_color(rgb(DANGER))
        .child(error)
}

struct ResizeTextarea {
    request: usize,
    editor: usize,
    height: Pixels,
    origin: Cell<Pixels>,
}
struct ResizePreview;

impl Render for ResizePreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn textarea(
    id: usize,
    editor: usize,
    label: &'static str,
    state: &Entity<TextareaState>,
    height: Pixels,
    cx: &Context<Workbench>,
) -> Div {
    div()
        .relative()
        .rounded(px(8.))
        .bg(rgb(BG_FIELD))
        .border_1()
        .border_color(rgb(BORDER_STRONG))
        .child(
            Textarea::new(state)
                .appearance(false)
                .h(height)
                .w_full()
                .font_family(MONO)
                .text_color(rgb(TEXT))
                .text_size(px(CODE_SIZE))
                .line_height(px(CODE_LINE))
                .aria_label(label),
        )
        .child(
            div()
                .id(("resize-textarea", editor))
                .absolute()
                .bottom_0()
                .right_0()
                .size(px(12.))
                .cursor_ns_resize()
                .text_size(px(10.))
                .text_color(rgb(TEXT_SUBTLE))
                .child("◢")
                .on_drag(
                    ResizeTextarea {
                        request: id,
                        editor,
                        height,
                        origin: Cell::new(px(0.)),
                    },
                    |drag, _, window, cx| {
                        drag.origin.set(window.mouse_position().y);
                        cx.new(|_| ResizePreview)
                    },
                )
                .on_drag_move(cx.listener(
                    move |this, event: &DragMoveEvent<ResizeTextarea>, _, cx| {
                        let drag = event.drag(cx);
                        if (drag.request, drag.editor) == (id, editor) {
                            this.drafts[id].body.heights[editor] =
                                (drag.height + event.event.position.y - drag.origin.get())
                                    .max(px(150.))
                                    .min(px(800.));
                            cx.notify();
                        }
                    },
                )),
        )
}

pub fn pick_file(
    cx: &mut Context<Workbench>,
    update: impl FnOnce(&mut Workbench, PathBuf, &mut Context<Workbench>) + 'static,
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
