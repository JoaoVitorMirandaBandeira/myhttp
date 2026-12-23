//! Editor de formulário multipart, visualização de upload por arquivo e conversão para transporte.

use std::{collections::HashMap, path::Path};

use gpui_kit::{
    component::{
        IndexPath,
        input::{Input, InputEvent, InputState},
        select::{Select, SelectEvent, SelectState},
    },
    prelude::*,
    *,
};
use myhttp_core::{PreparedField, PreparedUpload};
use myhttp_transport::{MultipartField, UploadBody};

use crate::{
    Icon, IconName, Workbench, action,
    body::{file_name, pick_file, size_label},
    environments::pending_message,
    pairs::{fixed_cell, flexible_cell, header_cell, input_cell, table, table_header, table_row},
    store::{
        MultipartKind, MultipartRow, UploadPathIssue, UploadPreview, UploadPreviewField,
        inspect_path,
    },
    theme::*,
};

const FIELD_TYPES: [&str; 2] = ["Texto", "Arquivo"];

/// O aviso de um problema de caminho e se ele é erro. Sem valor para uma variável que o script de
/// antes pode definir, o aviso é neutro, como na URL e no corpo.
fn issue_notice(issue: &UploadPathIssue, script_defines: bool) -> (String, bool) {
    match issue {
        UploadPathIssue::UndefinedVariable(name) if script_defines => {
            (pending_message(&[format!("{{{{{name}}}}}")]), false)
        }
        _ => (issue.to_string(), true),
    }
}

pub fn to_upload_body(upload: PreparedUpload) -> UploadBody {
    match upload {
        PreparedUpload::File(path) => UploadBody::File(path),
        PreparedUpload::Multipart(fields) => UploadBody::Multipart(
            fields
                .into_iter()
                .map(|field| match field {
                    PreparedField::Text { name, value } => MultipartField::Text { name, value },
                    PreparedField::File {
                        name,
                        path,
                        file_name,
                        content_type,
                    } => MultipartField::File {
                        name,
                        path,
                        file_name,
                        content_type,
                    },
                })
                .collect(),
        ),
    }
}

pub struct MultipartEditor {
    request: usize,
    rows: Vec<MultipartDraftRow>,
}

struct MultipartDraftRow {
    kind: MultipartKind,
    select: Entity<SelectState<Vec<&'static str>>>,
    name: Entity<InputState>,
    value: Entity<InputState>,
    path: String,
    file_name: Entity<InputState>,
    content_type: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl MultipartEditor {
    pub fn new(
        request: usize,
        data: &[MultipartRow],
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let mut editor = Self {
            request,
            rows: Vec::new(),
        };
        editor.rows = data
            .iter()
            .map(|row| editor.build_row(row, window, cx))
            .collect();
        editor
    }

    pub fn snapshot(&self, cx: &App) -> Vec<MultipartRow> {
        self.rows
            .iter()
            .map(|row| MultipartRow {
                kind: row.kind,
                name: row.name.read(cx).value().to_string(),
                value: row.value.read(cx).value().to_string(),
                path: row.path.clone(),
                file_name: row.file_name.read(cx).value().to_string(),
                content_type: row.content_type.read(cx).value().to_string(),
            })
            .collect()
    }

    pub fn preferred_height(&self) -> f32 {
        154. + 64. * self.rows.len() as f32
    }

    fn build_row(
        &self,
        data: &MultipartRow,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> MultipartDraftRow {
        let selected = match data.kind {
            MultipartKind::Text => 0,
            MultipartKind::File => 1,
        };
        let select = cx.new(|cx| {
            SelectState::new(
                FIELD_TYPES.to_vec(),
                Some(IndexPath::default().row(selected)),
                window,
                cx,
            )
        });
        let mut make_input =
            |placeholder: &'static str, initial: &str, cx: &mut Context<Workbench>| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(initial.to_owned())
                })
            };
        let name = make_input("nome do campo", &data.name, cx);
        let value = make_input("valor", &data.value, cx);
        let file_name = make_input("nome do arquivo (opcional)", &data.file_name, cx);
        let content_type = make_input("MIME (opcional)", &data.content_type, cx);

        let request = self.request;
        let row_id = name.entity_id();
        let mut subscriptions = [&name, &value, &file_name, &content_type]
            .into_iter()
            .map(|input| {
                cx.subscribe(input, move |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => this.touch(request, cx),
                    InputEvent::Focus | InputEvent::Blur => cx.notify(),
                    _ => {}
                })
            })
            .collect::<Vec<_>>();

        subscriptions.push(cx.subscribe(
            &select,
            move |this, _, event: &SelectEvent<Vec<&'static str>>, cx| {
                if let SelectEvent::Confirm(Some(label)) = event
                    && let Some(row) = this.drafts[request].body.multipart.row_mut(row_id)
                {
                    row.kind = if *label == "Arquivo" {
                        MultipartKind::File
                    } else {
                        MultipartKind::Text
                    };
                    this.touch(request, cx);
                }
            },
        ));

        MultipartDraftRow {
            kind: data.kind,
            select,
            name,
            value,
            path: data.path.clone(),
            file_name,
            content_type,
            _subscriptions: subscriptions,
        }
    }

    fn row_mut(&mut self, row_id: EntityId) -> Option<&mut MultipartDraftRow> {
        self.rows
            .iter_mut()
            .find(|row| row.name.entity_id() == row_id)
    }

    pub fn render(
        &self,
        variables: &HashMap<SharedString, SharedString>,
        script_defines: bool,
        window: &Window,
        cx: &Context<Workbench>,
    ) -> Div {
        let request = self.request;
        div()
            .flex()
            .flex_col()
            .child(
                table()
                    .child(
                        table_header()
                            .child(header_cell("Campo", 1.))
                            .child(fixed_cell(110., true).child("Tipo"))
                            .child(header_cell("Valor / Arquivo", 2.2))
                            .child(fixed_cell(40., true)),
                    )
                    .children(self.rows.iter().enumerate().map(|(i, row)| {
                        let row_id = row.name.entity_id();
                        let value_cell = match row.kind {
                            MultipartKind::Text => input_cell(&row.value, 2.2, true, window, cx),
                            MultipartKind::File => {
                                let status = inspect_path(&row.path, |var| {
                                    variables
                                        .get(&SharedString::new(var))
                                        .map(SharedString::as_ref)
                                });
                                let label = if status.resolved.trim().is_empty() {
                                    "Selecionar arquivo".to_owned()
                                } else {
                                    let name = file_name(Path::new(&status.resolved));
                                    if name.is_empty() {
                                        status.resolved.clone()
                                    } else {
                                        name
                                    }
                                };
                                let notice = status
                                    .issue
                                    .as_ref()
                                    .map(|issue| issue_notice(issue, script_defines));
                                let failing = notice.as_ref().is_some_and(|(_, error)| *error);
                                let detail = if let Some((text, error)) = notice {
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(if error { DANGER } else { TEXT_MUTED }))
                                        .truncate()
                                        .child(text)
                                } else {
                                    let size = status.size.map(size_label).unwrap_or_default();
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(TEXT_MUTED))
                                        .truncate()
                                        .child(format!("{size} · {}", status.resolved))
                                };
                                flexible_cell(2.2)
                                    .py(px(6.))
                                    .flex_col()
                                    .items_stretch()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .min_w_0()
                                            .child(
                                                action(("pick-multipart-file", row_id))
                                                    .min_w_0()
                                                    .gap_2()
                                                    .text_color(rgb(if failing {
                                                        DANGER
                                                    } else if row.path.is_empty() {
                                                        ACCENT_TEXT
                                                    } else {
                                                        TEXT
                                                    }))
                                                    .child(
                                                        Icon::new(IconName::Paperclip)
                                                            .size(px(14.))
                                                            .flex_none(),
                                                    )
                                                    .child(div().min_w_0().truncate().child(label))
                                                    .on_click(cx.listener(move |_, _, _, cx| {
                                                        pick_file(cx, move |this, path, cx| {
                                                            if let Some(row) = this.drafts[request]
                                                                .body
                                                                .multipart
                                                                .row_mut(row_id)
                                                            {
                                                                row.path = path
                                                                    .to_string_lossy()
                                                                    .into_owned();
                                                                this.touch(request, cx);
                                                            }
                                                        });
                                                    })),
                                            )
                                            .child(div().flex_1().min_w_0().child(detail)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .rounded(px(4.))
                                                    .border_1()
                                                    .border_color(rgb(BORDER))
                                                    .bg(rgb(BG_FIELD))
                                                    .px_2()
                                                    .child(
                                                        Input::new(&row.file_name)
                                                            .appearance(false)
                                                            .font_family(MONO)
                                                            .text_size(px(12.))
                                                            .aria_label("Nome do arquivo opcional")
                                                            .w_full(),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .rounded(px(4.))
                                                    .border_1()
                                                    .border_color(rgb(BORDER))
                                                    .bg(rgb(BG_FIELD))
                                                    .px_2()
                                                    .child(
                                                        Input::new(&row.content_type)
                                                            .appearance(false)
                                                            .font_family(MONO)
                                                            .text_size(px(12.))
                                                            .aria_label("MIME opcional")
                                                            .w_full(),
                                                    ),
                                            ),
                                    )
                            }
                        };

                        table_row(("multipart-row", row_id), true)
                            .child(input_cell(&row.name, 1., true, window, cx))
                            .child(
                                fixed_cell(110., true).child(
                                    Select::new(&row.select)
                                        .appearance(false)
                                        .w_full()
                                        .accessibility_label("Tipo do campo"),
                                ),
                            )
                            .child(value_cell)
                            .child(
                                fixed_cell(40., true).child(
                                    action(("remove-multipart", row_id))
                                        .size(px(28.))
                                        .child("×")
                                        .accessibility_label("Remover campo")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.drafts[request].body.multipart.rows.remove(i);
                                            this.touch(request, cx);
                                        })),
                                ),
                            )
                    })),
            )
            .child(
                action("add-multipart-field")
                    .self_start()
                    .mt(px(10.))
                    .text_color(rgb(ACCENT_TEXT))
                    .child("+ Adicionar campo")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let editor = &mut this.drafts[request].body.multipart;
                        let row = editor.build_row(&MultipartRow::text("", ""), window, cx);
                        editor.rows.push(row);
                        this.touch(request, cx);
                    })),
            )
    }
}

pub fn render_file_body(
    request: usize,
    raw_path: &str,
    variables: &HashMap<SharedString, SharedString>,
    script_defines: bool,
    cx: &Context<Workbench>,
) -> Div {
    let status = inspect_path(raw_path, |var| {
        variables
            .get(&SharedString::new(var))
            .map(SharedString::as_ref)
    });
    let (title, subtitle, has_issue) = if raw_path.trim().is_empty() {
        (
            "Selecionar arquivo".to_owned(),
            "Caminho ausente: selecione um arquivo para enviar por streaming.".to_owned(),
            true,
        )
    } else if let Some(issue) = &status.issue {
        let name = file_name(Path::new(&status.resolved));
        let (notice, error) = issue_notice(issue, script_defines);
        (
            if name.is_empty() {
                status.resolved.clone()
            } else {
                name
            },
            notice,
            error,
        )
    } else {
        let size = status.size.map(size_label).unwrap_or_default();
        (
            file_name(Path::new(&status.resolved)),
            format!("{size} · {} · enviado por streaming", status.resolved),
            false,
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
            .border_color(rgb(if has_issue { DANGER } else { BORDER_STRONG }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(40.))
                    .flex_none()
                    .rounded(px(8.))
                    .bg(rgb(BG_RAISED))
                    .text_color(rgb(if has_issue { DANGER } else { ACCENT_TEXT }))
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
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(if has_issue { DANGER } else { TEXT_MUTED }))
                            .child(subtitle),
                    ),
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                pick_file(cx, move |this, path, cx| {
                    this.drafts[request]
                        .body
                        .set_binary_path(path.to_string_lossy().into_owned());
                    this.touch(request, cx);
                })
            })),
    )
}

pub fn render_upload_preview(upload: &UploadPreview) -> Div {
    match upload {
        UploadPreview::File { path, size, issue } => {
            let detail = if let Some(issue) = issue {
                div().text_color(rgb(DANGER)).child(issue.to_string())
            } else {
                let size = size.map(size_label).unwrap_or_default();
                div()
                    .font_family(MONO)
                    .text_color(rgb(TEXT_SECONDARY))
                    .child(format!("{path} ({size})"))
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(rgb(TEXT_MUTED)).child("Corpo: Arquivo"))
                .child(detail)
        }
        UploadPreview::Multipart(fields) => {
            let heading = div()
                .text_color(rgb(TEXT_MUTED))
                .child(format!("Corpo: Multipart ({} campo(s))", fields.len()));
            if fields.is_empty() {
                return div().flex().flex_col().gap_1().child(heading);
            }
            div().flex().flex_col().gap_2().child(heading).child(
                table()
                    .child(
                        table_header()
                            .child(header_cell("Campo", 1.))
                            .child(fixed_cell(84., true).child("Tipo"))
                            .child(header_cell("Conteúdo / Caminho", 2.2)),
                    )
                    .children(fields.iter().enumerate().map(|(row, field)| match field {
                        UploadPreviewField::Text { name, value } => {
                            let shown = if value.is_empty() {
                                "(vazio)".to_owned()
                            } else {
                                value.clone()
                            };
                            table_row(("upload-preview", row), true)
                                .font_family(MONO)
                                .child(
                                    flexible_cell(1.)
                                        .text_color(rgb(ACCENT_TEXT))
                                        .child(name.clone()),
                                )
                                .child(fixed_cell(84., true).child("Texto"))
                                .child(flexible_cell(2.2).child(shown))
                        }
                        UploadPreviewField::File {
                            name,
                            path,
                            file_name,
                            content_type,
                            size,
                            issue,
                        } => {
                            let mut parts = Vec::new();
                            if !path.is_empty() {
                                parts.push(path.clone());
                            }
                            if let Some(file_name) = file_name {
                                parts.push(format!("arquivo={file_name}"));
                            }
                            if let Some(mime) = content_type {
                                parts.push(format!("MIME={mime}"));
                            }
                            if let Some(size) = size {
                                parts.push(size_label(*size));
                            }
                            let summary = if parts.is_empty() {
                                "(sem caminho)".to_owned()
                            } else {
                                parts.join(" · ")
                            };
                            table_row(("upload-preview", row), true)
                                .font_family(MONO)
                                .child(
                                    flexible_cell(1.)
                                        .text_color(rgb(ACCENT_TEXT))
                                        .child(name.clone()),
                                )
                                .child(fixed_cell(84., true).child("Arquivo"))
                                .child(
                                    flexible_cell(2.2)
                                        .py_1()
                                        .flex_col()
                                        .items_start()
                                        .gap(px(2.))
                                        .child(summary)
                                        .when_some(issue.as_ref(), |cell, issue| {
                                            cell.child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(DANGER))
                                                    .child(issue.to_string()),
                                            )
                                        }),
                                )
                        }
                    })),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::issue_notice;
    use crate::store::UploadPathIssue;

    #[test]
    fn variavel_sem_valor_com_script_que_pode_defini_la_e_aviso_neutro() {
        let issue = UploadPathIssue::UndefinedVariable("dir".to_owned());
        let (text, error) = issue_notice(&issue, true);
        assert_eq!(
            text,
            "{{dir}} ainda não tem valor: o script pode defini-la."
        );
        assert!(!error);
    }

    #[test]
    fn variavel_sem_valor_sem_script_continua_erro() {
        let issue = UploadPathIssue::UndefinedVariable("dir".to_owned());
        let (text, error) = issue_notice(&issue, false);
        assert_eq!(text, issue.to_string());
        assert!(error);
    }

    #[test]
    fn outros_problemas_continuam_erro_mesmo_com_script() {
        let issue = UploadPathIssue::NotFound(PathBuf::from("/tmp/ausente.bin"));
        let (text, error) = issue_notice(&issue, true);
        assert_eq!(text, issue.to_string());
        assert!(error);
    }
}
