//! Abas de requisição ao longo do tempo: rascunho automático, recuperação, fechamento e
//! o que muda nelas quando a árvore muda.

use std::time::Duration;

use gpui_kit::{prelude::*, *};

use crate::{
    Draft, TabKey, Workbench,
    dialog::Dialog,
    environments::Environment,
    response::ResponseState,
    store::{self, Change, DraftState, Edit, NodeRef},
};

/// Tempo sem digitar até guardar o rascunho.
const AUTOSAVE_DELAY: Duration = Duration::from_secs(2);

/// Se o fechamento já avisou de edição sem rascunho. Editar ou salvar outra aba
/// faz o próximo fechamento avisar de novo enquanto houver edição não gravada.
#[derive(Default)]
pub struct CloseWarning(bool);

impl CloseWarning {
    pub fn edited(&mut self) {
        self.0 = false;
    }

    pub fn saved(&mut self) {
        self.0 = false;
    }

    /// Devolve se pode fechar, dadas as abas de requisição sem rascunho, as de pasta ou
    /// coleção e os ambientes com alterações, e se a troca do ambiente ativo não foi
    /// gravada; o primeiro pedido com algo a perder só avisa.
    pub fn allow(
        &mut self,
        lost: &[usize],
        scopes: &[usize],
        environments: &[usize],
        active_environment: bool,
    ) -> bool {
        if lost.is_empty() && scopes.is_empty() && environments.is_empty() && !active_environment {
            return true;
        }
        std::mem::replace(&mut self.0, true)
    }
}

/// Uma aba de ambiente descartado não abre: quem a pede recebe o menu de ambientes.
pub fn tab_opens(key: TabKey, removed: impl Fn(usize) -> bool) -> bool {
    !matches!(key, TabKey::Environment(id) if removed(id))
}

impl Draft {
    /// O que a aba tem para salvar ou guardar.
    pub fn edit(&self, cx: &App) -> Result<Edit, String> {
        Ok(Edit {
            draft_id: self.draft_id.clone(),
            slot: self.slot,
            request_id: self.request_id.clone(),
            collection_id: self.collection_id.clone(),
            base: self.base.clone(),
            form: self.form(cx)?,
        })
    }

    /// A aba volta a ser igual ao arquivo.
    pub fn settle(&mut self) {
        self.dirty = false;
        self.edited = false;
        self.base = None;
        self.draft_notice = None;
    }

    /// Há algo que se perderia sem salvar.
    pub fn unsaved(&self) -> bool {
        !self.removed && self.dirty && self.edited
    }
}

impl Workbench {
    /// Marca a aba como alterada e reinicia a espera do rascunho automático.
    pub fn touch(&mut self, id: usize, cx: &mut Context<Self>) {
        let draft = &mut self.drafts[id];
        draft.dirty = true;
        draft.edited = true;
        self.close_warning.edited();
        self.schedule_autosave(cx);
        cx.notify();
    }

    pub fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        // Substituir a tarefa cancela a espera anterior.
        self.autosave = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(AUTOSAVE_DELAY).await;
            let _ = view.update(cx, |this, cx| {
                this.flush_drafts(cx);
            });
        }));
    }

    /// Guarda as abas alteradas e devolve as que não ficaram guardadas.
    pub fn flush_drafts(&mut self, cx: &mut Context<Self>) -> Vec<usize> {
        let mut ids = Vec::new();
        let mut edits = Vec::new();
        let mut kept_out = Vec::new();
        for (id, draft) in self.drafts.iter_mut().enumerate() {
            if !draft.unsaved() {
                continue;
            }
            match draft.edit(cx) {
                Ok(edit) => {
                    ids.push(id);
                    edits.push(edit);
                }
                Err(reason) => {
                    draft.draft_notice = Some(reason);
                    kept_out.push(id);
                }
            }
        }
        // Sem nada a gravar, um aviso de falha anterior já não vale.
        if edits.is_empty() {
            self.draft_error = None;
        } else {
            match self.store.store_drafts(&edits) {
                Ok(states) => {
                    self.draft_error = None;
                    for (id, state) in ids.into_iter().zip(states) {
                        let draft = &mut self.drafts[id];
                        match state {
                            DraftState::Stored => draft.draft_notice = None,
                            DraftState::Clean => draft.settle(),
                            DraftState::Blocked(reason) => {
                                draft.draft_notice = Some(reason);
                                kept_out.push(id);
                            }
                        }
                    }
                }
                Err(error) => {
                    // Sem gravação, cada aba avisa em uma linha; o detalhe fica na faixa do topo.
                    for &id in &ids {
                        self.drafts[id].draft_notice =
                            Some("O arquivo não pôde ser gravado.".to_owned());
                    }
                    self.draft_error = Some(format!(
                        "Os rascunhos não foram guardados. {error} As edições continuam na janela."
                    ));
                    kept_out.extend(ids);
                }
            }
        }
        cx.notify();
        kept_out
    }

    /// Guarda os rascunhos antes de fechar a janela. Se algo se perderia, segura o
    /// primeiro fechamento e avisa.
    pub fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Só a aba ativa pode ter um verbo pendente; trocar de aba o descarta.
        let invalid = self
            .current_request()
            .filter(|&id| self.settle_custom_method(id, window, cx));
        let mut lost = self.flush_drafts(cx);
        if let Some(id) = invalid
            && !lost.contains(&id)
        {
            lost.push(id);
        }
        // Pasta, coleção e ambiente não têm rascunho.
        let scopes: Vec<_> = (0..self.scopes.len())
            .filter(|&id| self.scope_dirty(id, cx))
            .collect();
        let environments: Vec<_> = (0..self.environments.len())
            .filter(|&id| self.environment_dirty(id, cx))
            .collect();
        let active = self.active_environment_unsaved();
        if self
            .close_warning
            .allow(&lost, &scopes, &environments, active)
        {
            return true;
        }
        let names: Vec<_> = lost
            .into_iter()
            .map(|id| format!("\"{}\"", self.drafts[id].name.read(cx).value()))
            .chain(
                scopes
                    .into_iter()
                    .map(|id| format!("\"{}\"", self.scope_name(id))),
            )
            .chain(
                environments
                    .into_iter()
                    .map(|id| format!("ambiente \"{}\"", self.environments[id].label(cx))),
            )
            .chain(active.then(|| "troca do ambiente ativo".to_owned()))
            .collect();
        self.save_error = Some(format!(
            "Há alterações sem rascunho: {}. Salve, ou feche de novo para sair e perdê-las.",
            names.join(", ")
        ));
        false
    }

    /// Reabre as abas dos rascunhos do arquivo. Devolve se alguma foi aberta.
    pub fn restore_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (recovered, notice) = self.store.recover_drafts();
        self.save_error = notice;
        let mut first = None;
        for item in recovered {
            let id = self.drafts.len();
            let mut draft = Draft::new(id, item.slot, &item.request, window, cx);
            if let Some((collection, request)) = item.slot {
                let saved = &self.store.workspace().collections[collection].requests[request];
                let mut form = store::form_from_request(&item.request);
                store::recall_auth(&mut form, saved);
                draft.auth.set(&form.auth_fields(), window, cx);
            }
            draft.draft_id = item.draft_id;
            draft.request_id = item.request.id.clone();
            draft.collection_id = item.collection_id;
            draft.base = Some(item.request);
            draft.dirty = true;
            draft.edited = true;
            self.drafts.push(draft);
            self.select(id, cx);
            first.get_or_insert(id);
        }
        if let Some(id) = first {
            self.select(id, cx);
        }
        first.is_some()
    }

    /// Fecha a aba, perguntando antes se ela tem alterações.
    pub fn request_close(&mut self, key: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = match key {
            TabKey::Request(id) => {
                let editing = self.drafts[id].editing_custom_method;
                let invalid = self.settle_custom_method(id, window, cx);
                let unsaved = invalid || self.drafts[id].unsaved();
                // O campo confirmado sai da tela; cancelar a pergunta volta ao seletor.
                if unsaved && editing && !invalid {
                    let select = self.drafts[id].method_select.clone();
                    select.update(cx, |select, cx| select.focus(window, cx));
                }
                unsaved
            }
            TabKey::Scope(id) => self.scope_dirty(id, cx),
            TabKey::Environment(id) => self.environment_dirty(id, cx),
            // A tela de rede guarda o formulário.
            TabKey::Network => false,
        };
        if unsaved {
            self.open_dialog(
                Dialog::Close {
                    tab: key,
                    highlighted: 0,
                },
                window,
                cx,
            );
            return;
        }
        self.close_tab(key, cx);
    }

    /// Antes de fechar, confirma o verbo digitado sem Enter, como ao salvar; o campo vazio
    /// não é uma alteração. Devolve se sobrou um texto inválido.
    fn settle_custom_method(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Sem o campo aberto, o aviso sobre o verbo do arquivo continua na tela.
        if !self.drafts[id].editing_custom_method {
            return false;
        }
        let input = &self.drafts[id].custom_method_input;
        if input.read(cx).value().trim().is_empty() {
            self.discard_custom_method(id);
        } else {
            self.confirm_custom_method(id, window, cx);
        }
        self.drafts[id].editing_custom_method
    }

    pub fn save_and_close(&mut self, tab: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        self.open_tab(tab, cx);
        let saved = match tab {
            TabKey::Request(id) => self.save_request(id, window, cx),
            TabKey::Scope(id) => self.save_scope(id, cx),
            TabKey::Environment(id) => self.save_environment(id, cx),
            TabKey::Network => false,
        };
        if saved {
            self.close_tab(tab, cx);
        }
    }

    /// Descarta o rascunho e a edição; a aba de uma requisição salva volta ao arquivo.
    pub fn discard_and_close(&mut self, tab: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        let id = match tab {
            TabKey::Network => return,
            TabKey::Request(id) => id,
            // Fechada, a aba de pasta ou coleção é recriada do arquivo na próxima abertura.
            TabKey::Scope(_) => {
                self.close_tab(tab, cx);
                return;
            }
            TabKey::Environment(id) => {
                self.close_tab(tab, cx);
                self.discard_environment(id, window, cx);
                return;
            }
        };
        if let Err(error) = self.store.discard_draft(&self.drafts[id].draft_id) {
            self.save_error = Some(format!("O rascunho não foi descartado. {error}"));
            cx.notify();
            return;
        }
        self.close_tab(TabKey::Request(id), cx);
        match self.drafts[id].slot {
            Some((collection, request)) => {
                let saved =
                    self.store.workspace().collections[collection].requests[request].clone();
                // A posição na lista é o que as inscrições guardam.
                self.drafts[id] = Draft::new(id, Some((collection, request)), &saved, window, cx);
            }
            None => self.drafts[id].removed = true,
        }
        cx.notify();
    }

    /// O ambiente volta ao arquivo; o que nunca foi salvo sai da lista.
    fn discard_environment(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(slot) = self.environments[id].slot {
            let form = store::env_form(&self.store.workspace().environments[slot]);
            self.environments[id] = Environment::new(&form, Some(slot), window, cx);
        } else {
            self.environments[id].removed = true;
            // Sem o escolhido, o ativo volta a ser o do arquivo.
            if self.active_environment == Some(id) {
                let workspace = self.store.workspace();
                self.active_environment = self.environments.iter().position(|environment| {
                    environment.slot.is_some_and(|slot| {
                        workspace.environments[slot].id == workspace.active_environment
                    })
                });
                self.active_environment_touched = false;
            }
        }
        cx.notify();
    }

    /// Grava uma mudança na árvore e ajusta as abas. Devolve o item criado.
    pub fn change(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<NodeRef>, String> {
        let outcome = self.store.change(&change)?;
        self.save_error = None;
        for id in 0..self.drafts.len() {
            let draft = &mut self.drafts[id];
            if draft.removed {
                continue;
            }
            // Excluída a coleção de destino, a requisição nova vai para a primeira.
            if let Change::Delete(NodeRef::Collection(deleted)) = &change
                && draft.collection_id.as_ref() == Some(deleted)
            {
                draft.collection_id = None;
            }
            let Some(slot) = draft.slot else {
                continue;
            };
            if let Some(slot) = outcome.slot(slot) {
                draft.slot = Some(slot);
            } else {
                draft.removed = true;
                if matches!(draft.response, ResponseState::Sending(_)) {
                    draft.response = ResponseState::Cancelled;
                }
                self.close_tab(TabKey::Request(id), cx);
            }
        }
        if let Change::Rename(NodeRef::Request(renamed), _) = &change {
            self.show_saved_name(renamed, window, cx);
        }
        if let Some(moved) = &outcome.moved {
            self.tree.folder_moved(moved);
        }
        for id in 0..self.scopes.len() {
            let tab = &mut self.scopes[id];
            if tab.removed {
                continue;
            }
            if let Some(moved) = &outcome.moved
                && let NodeRef::Folder { collection, path } = &mut tab.node
                && let Some((to_collection, to_path)) = moved.relocate(collection, path)
            {
                *collection = to_collection;
                *path = to_path;
            }
            if self.store.node_name(&tab.node).is_none() {
                tab.removed = true;
                self.close_tab(TabKey::Scope(id), cx);
            }
        }
        // Os rascunhos das abas abertas podem precisar de nova gravação.
        self.schedule_autosave(cx);
        cx.notify();
        Ok(outcome.created)
    }

    fn show_saved_name(&mut self, request_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        for draft in self.drafts.iter().filter(|draft| !draft.removed) {
            let Some((collection, request)) = draft.slot else {
                continue;
            };
            let saved = &self.store.workspace().collections[collection].requests[request];
            if saved.id == request_id {
                let name = saved.name.clone();
                draft
                    .name
                    .update(cx, |input, cx| input.set_value(name, window, cx));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CloseWarning, tab_opens};
    use crate::TabKey;

    #[test]
    fn only_a_discarded_environment_refuses_its_tab() {
        let discarded = |id: usize| id == 1;
        assert!(!tab_opens(TabKey::Environment(1), discarded));
        assert!(tab_opens(TabKey::Environment(0), discarded));
        assert!(tab_opens(TabKey::Request(1), discarded));
        assert!(tab_opens(TabKey::Scope(1), discarded));
    }

    #[test]
    fn closing_warns_only_when_something_would_be_lost() {
        assert!(CloseWarning::default().allow(&[], &[], &[], false));
        for (lost, scopes, environments, active) in [
            (&[0][..], &[][..], &[][..], false),
            (&[], &[0], &[], false),
            (&[], &[], &[0], false),
            (&[], &[], &[], true),
        ] {
            let mut warning = CloseWarning::default();
            assert!(!warning.allow(lost, scopes, environments, active));
            assert!(warning.allow(lost, scopes, environments, active));
        }
    }

    #[test]
    fn saving_another_tab_makes_the_close_warning_come_back() {
        let mut warning = CloseWarning::default();
        assert!(!warning.allow(&[0], &[], &[], false));
        warning.saved();
        assert!(!warning.allow(&[0], &[], &[], false));
        assert!(warning.allow(&[0], &[], &[], false));
        assert!(warning.allow(&[], &[], &[], false));
        warning.edited();
        assert!(!warning.allow(&[0], &[], &[], false));
    }
}
