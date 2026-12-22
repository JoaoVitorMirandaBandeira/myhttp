//! Ação "Importar…": escolha do arquivo, confirmação do que entra e gravação.

use std::rc::Rc;

use gpui_kit::{prelude::*, *};

use crate::{
    Section, Workbench,
    dialog::Dialog,
    environments::Environment,
    store::{self, Import, NodeRef, Summary},
    theme::*,
};

/// Avisos desenhados na confirmação; os demais só são contados.
const SHOWN_WARNINGS: usize = 200;

impl Workbench {
    /// Pede o arquivo e o interpreta fora da thread da interface. Um novo pedido abandona o
    /// anterior.
    pub fn pick_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Importar".into()),
        });
        self.importing = Some(cx.spawn_in(window, async move |view, cx| {
            let result = match receiver.await {
                Ok(Ok(paths)) => {
                    // Escolha cancelada.
                    let Some(path) = paths.and_then(|mut paths| paths.pop()) else {
                        return;
                    };
                    cx.background_executor()
                        .spawn(async move { store::read_import(&path) })
                        .await
                }
                Ok(Err(error)) => Err(format!("Não foi possível escolher o arquivo: {error}")),
                Err(_) => return,
            };
            let _ = view.update_in(cx, |this, window, cx| {
                this.confirm_import(result, window, cx);
            });
        }));
    }

    fn confirm_import(
        &mut self,
        result: Result<Import, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = result.and_then(|import| {
            // Outra pergunta aberta enquanto o arquivo era lido não é substituída.
            if self.dialog.is_some() {
                return Err("Feche a caixa aberta e importe de novo.".to_owned());
            }
            let summary = self.store.preview_import(&import)?;
            self.open_dialog(
                Dialog::Import {
                    import: Rc::new(import),
                    summary,
                    highlighted: 0,
                },
                window,
                cx,
            );
            Ok(())
        });
        if let Err(error) = opened {
            self.report_import(error);
        }
        cx.notify();
    }

    /// Grava a importação confirmada. As abas e os rascunhos abertos ficam como estão.
    pub fn apply_import(&mut self, import: &Import, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.store.workspace().environments.len();
        match self.store.import(import) {
            Ok(collection) => {
                self.save_error = None;
                // Os ambientes entram no fim; a lista da janela não é refeita.
                for slot in before..self.store.workspace().environments.len() {
                    let form = store::env_form(&self.store.workspace().environments[slot]);
                    self.environments
                        .push(Environment::new(&form, Some(slot), window, cx));
                }
                self.section = if collection.is_some() {
                    Section::Collections
                } else {
                    Section::Environments
                };
                self.tree.reveal(collection.map(NodeRef::Collection));
                self.focus_tree(window, cx);
            }
            Err(error) => self.report_import(error),
        }
        cx.notify();
    }

    fn report_import(&mut self, error: String) {
        self.save_error = Some(format!("A importação não foi feita. {error}"));
    }
}

/// Lista rolável do que entra e dos avisos.
pub fn summary_view(summary: &Summary) -> Stateful<Div> {
    let requests: usize = summary.collections.iter().map(|(_, count)| count).sum();
    let totals = format!(
        "Coleções: {} · Requisições: {requests} · Ambientes: {}",
        summary.collections.len(),
        summary.environments.len()
    );
    let entries = summary
        .collections
        .iter()
        .map(|(name, count)| format!("Coleção \"{name}\": {count} requisição(ões)."))
        .chain(
            summary
                .environments
                .iter()
                .map(|name| format!("Ambiente \"{name}\".")),
        );
    let hidden = summary.warnings.len().saturating_sub(SHOWN_WARNINGS);
    let warnings = summary
        .warnings
        .iter()
        .take(SHOWN_WARNINGS)
        .map(|warning| format!("Aviso: {warning}"))
        .chain((hidden > 0).then(|| format!("Há mais {hidden} aviso(s) não listado(s).")));
    div()
        .id("import-summary")
        .max_h(px(240.))
        .overflow_y_scroll()
        .text_color(rgb(TEXT_SECONDARY))
        .child(div().text_color(rgb(TEXT)).child(totals))
        .children(entries.map(|line| div().child(line)))
        .children(warnings.map(|line| div().mt_1().text_color(rgb(WARNING)).child(line)))
}
