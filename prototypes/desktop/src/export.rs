//! Ação "Exportar…": escolha do destino, prévia do que sai, confirmação e gravação. A leitura do
//! arquivo e a gravação rodam fora da thread da interface, como na importação.

use std::{path::PathBuf, sync::Arc};

use gpui_kit::{prelude::*, *};

use crate::{
    Workbench, action,
    dialog::{Dialog, Transfer},
    store::{
        self,
        export::{Kind, Output, Prepared, UNCLEANED},
    },
    theme::*,
};

/// Valores removidos e perdas listados na confirmação; os demais só são contados.
const SHOWN_LINES: usize = 200;

impl Workbench {
    /// Os botões **Importar…** e **Exportar…** abrem a escolha do formato antes do seletor.
    pub fn ask_transfer(
        &mut self,
        transfer: Transfer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_dialog(
            Dialog::Choose {
                transfer,
                highlighted: 0,
            },
            window,
            cx,
        );
    }

    /// Botões de importar e exportar, abaixo do título de **Coleções**.
    pub fn transfer_row(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .pb_2()
            .flex_none()
            .child(
                action("import")
                    .h(px(28.))
                    .px_2()
                    .text_size(px(12.))
                    .child("Importar…")
                    .accessibility_label("Importar coleções e ambientes")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.ask_transfer(Transfer::Import, window, cx);
                    })),
            )
            .child(
                action("export")
                    .h(px(28.))
                    .px_2()
                    .text_size(px(12.))
                    .child("Exportar…")
                    .accessibility_label("Exportar coleções e ambientes")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.ask_transfer(Transfer::Export, window, cx);
                    })),
            )
    }

    /// Escolhe o destino e prepara a exportação fora da thread da interface. Sai o que está salvo
    /// no arquivo: as alterações não salvas ficam de fora, e a confirmação avisa.
    pub fn pick_export(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.export_error = None;
        if self.export_busy {
            self.report_export("Uma exportação já está em andamento.".to_owned());
            cx.notify();
            return;
        }
        let saved = match self.store.saved_path() {
            Ok(path) => path.to_path_buf(),
            Err(error) => {
                self.report_export(error);
                cx.notify();
                return;
            }
        };
        self.export_busy = true;
        self.export_notice = None;
        let folder = (kind == Kind::Folder).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("Exportar aqui".into()),
            })
        });
        let file = (kind == Kind::Insomnia).then(|| {
            let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            cx.prompt_for_new_path(&directory, Some("workspace-insomnia.json"))
        });
        let task = cx.spawn_in(window, async move |view, cx| {
            let chosen = if let Some(receiver) = folder {
                match receiver.await {
                    Ok(Ok(paths)) => Ok(paths.and_then(|mut paths| paths.pop())),
                    Ok(Err(error)) => Err(format!("Não foi possível escolher a pasta: {error}")),
                    // Escolha cancelada, ou o seletor fechado sem resposta.
                    Err(_) => Ok(None),
                }
            } else if let Some(receiver) = file {
                match receiver.await {
                    Ok(Ok(path)) => Ok(path),
                    Ok(Err(error)) => Err(format!("Não foi possível escolher o arquivo: {error}")),
                    Err(_) => Ok(None),
                }
            } else {
                Ok(None)
            };
            let prepared = match chosen {
                Ok(Some(chosen)) => Some(
                    cx.background_executor()
                        .spawn(async move { store::export::prepare(&saved, kind, &chosen) })
                        .await,
                ),
                // Cancelar não mostra nada.
                Ok(None) => None,
                Err(error) => Some(Err(error)),
            };
            let _ = view.update_in(cx, |this, window, cx| {
                this.confirm_export(prepared, window, cx);
            });
        });
        task.detach();
    }

    /// Abre a confirmação com o que foi preparado, ou mostra por que não foi possível.
    fn confirm_export(
        &mut self,
        prepared: Option<Result<Prepared, String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.export_busy = false;
        match prepared {
            None => {}
            Some(Err(error)) => self.report_export(error),
            Some(Ok(prepared)) => {
                // Outra pergunta aberta enquanto o arquivo era lido não é substituída.
                if self.dialog.is_some() {
                    self.report_export("Feche a caixa aberta e exporte de novo.".to_owned());
                } else {
                    let unsaved = self.unsaved_changes(cx);
                    self.open_dialog(
                        Dialog::Export {
                            export: Arc::new(prepared),
                            unsaved,
                            highlighted: 0,
                        },
                        window,
                        cx,
                    );
                }
            }
        }
        cx.notify();
    }

    /// Grava a exportação confirmada, fora da thread da interface. Não depende de outro pedido: uma
    /// nova exportação só começa depois que esta termina.
    pub fn write_export(&mut self, export: Arc<Prepared>, cx: &mut Context<Self>) {
        self.export_busy = true;
        self.export_error = None;
        self.export_notice = None;
        let stripped = export.stripped.len();
        let target = export.target.clone();
        cx.spawn(async move |view, cx| {
            let written = cx
                .background_executor()
                .spawn(async move { export.write() })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.export_busy = false;
                match written {
                    Ok(()) => {
                        this.export_notice = Some(format!(
                            "Exportado para {}. {stripped} valor(es) sensível(is) removido(s).",
                            target.display()
                        ));
                    }
                    Err(error) => {
                        this.export_error = Some(format!(
                            "A exportação para {} falhou. {error}",
                            target.display()
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn report_export(&mut self, error: String) {
        self.export_error = Some(format!("A exportação não foi feita. {error}"));
    }

    /// Há algo editado e não salvo. Não entra na exportação, que lê só o arquivo.
    fn unsaved_changes(&self, cx: &App) -> bool {
        self.drafts.iter().any(|draft| draft.unsaved())
            || (0..self.scopes.len()).any(|id| self.scope_dirty(id, cx))
            || (0..self.environments.len()).any(|id| self.environment_dirty(id, cx))
            || self.active_environment_unsaved()
    }
}

/// O que a exportação faz, na ordem em que a pessoa precisa ler: o destino, o aviso de alterações
/// não salvas e o que não é limpo, depois as listas. Mostra os lugares em que estavam os valores
/// removidos e as perdas, nunca os valores.
pub fn export_summary_view(export: &Prepared, unsaved: bool) -> Stateful<Div> {
    let target = export.target.display();
    let destination = match &export.output {
        Output::Folder(_) if export.updates => format!(
            "Atualiza a exportação em {target}. Os arquivos listados nela são sobrescritos pelo workspace salvo: mudanças do Git que não estiverem nele serão substituídas. Faça commit antes."
        ),
        Output::Folder(_) => format!("Cria a pasta {target}."),
        Output::Insomnia(_) => format!("Cria o arquivo {target}."),
    };
    let removed = if export.stripped.is_empty() {
        "Nenhum valor sensível é removido da exportação.".to_owned()
    } else {
        format!(
            "Valores sensíveis removidos da exportação: {}. Onde estavam:",
            export.stripped.len()
        )
    };
    let hidden = export.stripped.len().saturating_sub(SHOWN_LINES);
    let places = export
        .stripped
        .iter()
        .take(SHOWN_LINES)
        .map(|place| format!("· {place}"));
    let kept = (export.preserved > 0).then(|| match &export.output {
        Output::Folder(_) => format!(
            "Referências ao cofre mantidas: {}. Os valores continuam no cofre deste computador e não vão para o arquivo.",
            export.preserved
        ),
        Output::Insomnia(_) => format!(
            "Referências ao cofre mantidas como texto, sem efeito no Insomnia: {}.",
            export.preserved
        ),
    });
    let losses_hidden = export.losses.len().saturating_sub(SHOWN_LINES);
    div()
        .id("export-summary")
        .max_h(px(240.))
        .overflow_y_scroll()
        .text_color(rgb(TEXT_SECONDARY))
        .child(div().text_color(rgb(TEXT)).child(destination))
        .when(unsaved, |view| {
            view.child(div().mt_1().text_color(rgb(WARNING)).child(
                "Há alterações não salvas: a exportação leva só o que está salvo no arquivo.",
            ))
        })
        .child(div().mt_1().text_color(rgb(WARNING)).child(UNCLEANED))
        .child(div().mt_1().child(removed))
        .children(places.map(|line| div().child(line)))
        .when(hidden > 0, |view| {
            view.child(format!("Há mais {hidden} não listado(s)."))
        })
        .children(kept.map(|line| div().child(line)))
        .children(
            export
                .losses
                .iter()
                .take(SHOWN_LINES)
                .map(|loss| div().child(format!("Perda: {loss}"))),
        )
        .when(losses_hidden > 0, |view| {
            view.child(format!("Há mais {losses_hidden} perda(s) não listada(s)."))
        })
}
