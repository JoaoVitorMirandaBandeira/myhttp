//! Árvore lateral de coleções, com menu de contexto e atalhos.

use std::collections::{HashMap, HashSet};

use gpui_kit::{base::Button, prelude::*, *};

use crate::{
    HttpMethod, NARROW_WIDTH, Section, TabKey, Workbench, action,
    dialog::{CHOICES_CONTEXT, Dialog, NameTarget, PickConfirm, PickNext, PickPrevious},
    dot, method_label,
    store::{Change, Destination, Direction, MovedFolder, Node, NodeRef},
    theme::*,
};

actions!(arvore, [RenameNode, DeleteNode, OpenNodeMenu]);

const TREE_CONTEXT: &str = "MyhttpTree";

pub fn bind_keys(cx: &mut App) {
    let context = Some(TREE_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("f2", RenameNode, context),
        KeyBinding::new("delete", DeleteNode, context),
        KeyBinding::new("menu", OpenNodeMenu, context),
        KeyBinding::new("shift-f10", OpenNodeMenu, context),
    ]);
}

struct Menu {
    node: NodeRef,
    /// Mostrando os destinos de "Mover para…".
    moving: bool,
    highlighted: usize,
}

#[derive(Clone)]
enum Entry {
    NewRequest,
    NewFolder,
    Rename,
    Configure,
    Duplicate,
    Up,
    Down,
    MoveTo,
    Delete,
    Back,
    Destination(Destination),
}

impl Entry {
    fn label(&self) -> String {
        match self {
            Self::NewRequest => "Nova requisição",
            Self::NewFolder => "Nova pasta",
            Self::Rename => "Renomear (F2)",
            Self::Configure => "Variáveis e autenticação",
            Self::Duplicate => "Duplicar",
            Self::Up => "Mover para cima",
            Self::Down => "Mover para baixo",
            Self::MoveTo => "Mover para…",
            Self::Delete => "Excluir (Delete)",
            Self::Back => "← Voltar",
            Self::Destination(destination) => &destination.label,
        }
        .to_owned()
    }
}

pub struct TreeState {
    pub focus: FocusHandle,
    selected: Option<NodeRef>,
    menu: Option<Menu>,
    menu_focus: FocusHandle,
    menu_scroll: ScrollHandle,
    /// Coleções e pastas recolhidas, pelo ID da coleção; caminho vazio é a própria.
    closed: HashSet<(String, String)>,
}

impl TreeState {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            selected: None,
            menu: None,
            menu_focus: cx.focus_handle(),
            menu_scroll: ScrollHandle::new(),
            closed: HashSet::new(),
        }
    }

    pub fn close_menu(&mut self) -> bool {
        self.menu.take().is_some()
    }

    pub fn folder_moved(&mut self, moved: &MovedFolder) {
        self.closed = std::mem::take(&mut self.closed)
            .into_iter()
            .map(|(collection, path)| {
                moved
                    .relocate(&collection, &path)
                    .unwrap_or((collection, path))
            })
            .collect();
        if let Some(NodeRef::Folder { collection, path }) = &mut self.selected
            && let Some((to_collection, to_path)) = moved.relocate(collection, path)
        {
            *collection = to_collection;
            *path = to_path;
        }
    }

    /// Seleciona o item criado.
    pub fn reveal(&mut self, created: Option<NodeRef>) {
        if created.is_some() {
            self.selected = created;
        }
    }
}

/// Texto da confirmação de exclusão.
fn loss_text(count: usize) -> String {
    match count {
        0 => "Nenhuma requisição será perdida.".to_owned(),
        1 => "1 requisição será perdida, com as alterações não salvas dela.".to_owned(),
        _ => format!("{count} requisições serão perdidas, com as alterações não salvas delas."),
    }
}

impl Workbench {
    /// Cria a requisição no arquivo, abre a aba e foca o nome.
    pub fn new_in(
        &mut self,
        collection: Option<String>,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Sem coleção escolhida vai para a primeira, que também precisa aparecer aberta.
        let collection = collection.or_else(|| {
            let first = self.store.workspace().collections.first()?;
            Some(first.id.clone())
        });
        if let Some(collection) = &collection {
            self.tree
                .closed
                .remove(&(collection.clone(), String::new()));
            self.tree
                .closed
                .remove(&(collection.clone(), folder.clone()));
        }
        match self.change(Change::NewRequest { collection, folder }, window, cx) {
            Ok(Some(NodeRef::Request(id))) => {
                let slot = self
                    .store
                    .workspace()
                    .collections
                    .iter()
                    .enumerate()
                    .find_map(|(collection, item)| {
                        let index = item.requests.iter().position(|request| request.id == id)?;
                        Some((collection, index))
                    });
                if let Some((collection, request)) = slot {
                    self.open_request(collection, request, window, cx);
                    self.focus_name(window, cx);
                }
            }
            Ok(_) => {}
            Err(error) => self.save_error = Some(error),
        }
        cx.notify();
    }

    fn open_menu(&mut self, node: NodeRef, window: &mut Window, cx: &mut Context<Self>) {
        self.tree.selected = Some(node.clone());
        self.tree.menu = Some(Menu {
            node,
            moving: false,
            highlighted: 0,
        });
        self.tree.menu_scroll.scroll_to_item(0);
        let focus = self.tree.menu_focus.clone();
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    pub fn dismiss_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let closed = self.tree.close_menu();
        if closed {
            self.focus_tree(window, cx);
            cx.notify();
        }
        closed
    }

    fn menu_items(&self, menu: &Menu) -> Vec<Entry> {
        use Entry::*;
        if menu.moving {
            return std::iter::once(Back)
                .chain(
                    self.store
                        .destinations(&menu.node)
                        .into_iter()
                        .map(Destination),
                )
                .collect();
        }
        match menu.node {
            NodeRef::Collection(_) => vec![
                NewRequest, NewFolder, Configure, Rename, Duplicate, Up, Down, Delete,
            ],
            NodeRef::Folder { .. } => vec![
                NewRequest, NewFolder, Configure, Rename, Duplicate, Up, Down, MoveTo, Delete,
            ],
            NodeRef::Request(_) => vec![Rename, Duplicate, Up, Down, MoveTo, Delete],
        }
    }

    fn highlight_item(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(menu) = &self.tree.menu else {
            return;
        };
        let length = self.menu_items(menu).len();
        if let Some(menu) = &mut self.tree.menu {
            menu.highlighted = (menu.highlighted + if forward { 1 } else { length - 1 }) % length;
            self.tree.menu_scroll.scroll_to_item(menu.highlighted);
            cx.notify();
        }
    }

    fn pick_item(&mut self, position: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &self.tree.menu else {
            return;
        };
        let node = menu.node.clone();
        let Some(item) = self.menu_items(menu).into_iter().nth(position) else {
            return;
        };
        if matches!(item, Entry::MoveTo | Entry::Back) {
            if let Some(menu) = &mut self.tree.menu {
                menu.moving = matches!(item, Entry::MoveTo);
                menu.highlighted = 0;
                self.tree.menu_scroll.scroll_to_item(0);
                cx.notify();
            }
            return;
        }
        self.dismiss_menu(window, cx);
        let (collection, folder) = match &node {
            NodeRef::Collection(id) => (id.clone(), String::new()),
            NodeRef::Folder { collection, path } => (collection.clone(), path.clone()),
            NodeRef::Request(_) => Default::default(),
        };
        let change = match item {
            Entry::NewRequest => return self.new_in(Some(collection), folder, window, cx),
            Entry::NewFolder => {
                self.tree
                    .closed
                    .remove(&(collection.clone(), folder.clone()));
                let target = NameTarget::NewFolder {
                    collection,
                    parent: folder,
                };
                return self.ask_name(target, "Nova pasta", window, cx);
            }
            Entry::Rename => return self.rename_node(node, window, cx),
            Entry::Configure => return self.open_scope(node, window, cx),
            Entry::Delete => return self.delete_node(node, window, cx),
            Entry::Duplicate => Change::Duplicate(node),
            Entry::Up => Change::Shift(node, Direction::Up),
            Entry::Down => Change::Shift(node, Direction::Down),
            Entry::Destination(destination) => Change::Move {
                node,
                collection: destination.collection,
                folder: destination.folder,
            },
            Entry::MoveTo | Entry::Back => return,
        };
        match self.change(change, window, cx) {
            Ok(created) => self.tree.reveal(created),
            Err(error) => self.save_error = Some(error),
        }
    }

    /// Depois de ativar uma linha: se o foco já está na árvore, fica onde o Tab o deixou.
    fn keep_tree_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tree.focus.contains_focused(window, cx) {
            self.focus_tree(window, cx);
        }
    }

    /// Volta o foco para a árvore; escondida, ele fica na janela para os atalhos gerais.
    pub fn focus_tree(&self, window: &mut Window, cx: &mut Context<Self>) {
        let narrow = window.viewport_size().width < px(NARROW_WIDTH);
        if self.section == Section::Collections && (!narrow || self.narrow_sidebar) {
            self.tree.focus.focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
    }

    fn rename_node(&mut self, node: NodeRef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.store.node_name(&node) else {
            return;
        };
        // A caixa devolve o foco à árvore, onde os atalhos valem para o item selecionado.
        self.tree.selected = Some(node.clone());
        self.ask_name(NameTarget::Rename(node), &name, window, cx);
    }

    fn delete_node(&mut self, node: NodeRef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.store.node_name(&node) else {
            return;
        };
        let count = match self.store.removal_count(&node) {
            Ok(count) => count,
            Err(error) => {
                self.save_error = Some(error);
                cx.notify();
                return;
            }
        };
        let kind = match node {
            NodeRef::Collection(_) => "a coleção",
            NodeRef::Folder { .. } => "a pasta",
            NodeRef::Request(_) => "a requisição",
        };
        self.open_dialog(
            Dialog::Delete {
                node,
                question: format!("Excluir {kind} \"{name}\"?"),
                loss: loss_text(count),
                highlighted: 0,
            },
            window,
            cx,
        );
    }

    pub fn collection_tree(&self, cx: &Context<Self>) -> Stateful<Div> {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        let open = open_drafts(self.drafts.iter().map(|draft| (draft.slot, draft.removed)));
        let mut rows = Vec::new();
        for (collection, node) in self.store.tree().iter().enumerate() {
            rows.extend(self.folder_rows(collection, node, 0, &filter, &open, cx));
        }
        let empty = rows.is_empty();
        div()
            .id("collection-tree")
            .key_context(TREE_CONTEXT)
            .track_focus(&self.tree.focus)
            // Com o foco na própria árvore, os atalhos valem para o item selecionado.
            .on_action(cx.listener(|this, _: &RenameNode, window, cx| {
                if let Some(node) = this.tree.selected.clone() {
                    this.rename_node(node, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteNode, window, cx| {
                if let Some(node) = this.tree.selected.clone() {
                    this.delete_node(node, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenNodeMenu, window, cx| {
                if let Some(node) = this.tree.selected.clone() {
                    this.open_menu(node, window, cx);
                }
            }))
            .flex()
            .flex_col()
            .children(rows)
            .when(empty, |tree| {
                tree.child(
                    div()
                        .p_2()
                        .text_color(rgb(TEXT_MUTED))
                        .child(if filter.is_empty() {
                            "Nenhuma requisição ainda."
                        } else {
                            "Nenhuma requisição encontrada."
                        }),
                )
            })
    }

    /// Linhas de uma coleção ou pasta. Na busca, some o que não tem resultado.
    fn folder_rows(
        &self,
        collection: usize,
        node: &Node,
        depth: usize,
        filter: &str,
        open: &HashMap<(usize, usize), usize>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let searching = !filter.is_empty();
        let collection_id = &self.store.workspace().collections[collection].id;
        let mut children = Vec::new();
        for folder in &node.folders {
            children.extend(self.folder_rows(collection, folder, depth + 1, filter, open, cx));
        }
        for &index in &node.requests {
            children.extend(self.request_line(collection, index, depth + 1, filter, open, cx));
        }
        if searching && children.is_empty() {
            return Vec::new();
        }
        let key = (collection_id.clone(), node.path.clone());
        let open = searching || !self.tree.closed.contains(&key);
        let item = if depth == 0 {
            NodeRef::Collection(collection_id.clone())
        } else {
            NodeRef::Folder {
                collection: collection_id.clone(),
                path: node.path.clone(),
            }
        };
        let clicked = item.clone();
        let header = tree_button(
            SharedString::from(format!("folder-{collection}-{}", node.path)),
            open,
            node.name.clone(),
        )
        .pl(px(8. + 18. * depth as f32))
        .when(depth == 0, |button| button.font_weight(FontWeight::MEDIUM))
        .on_click(cx.listener(move |this, _, window, cx| {
            if !this.tree.closed.remove(&key) {
                this.tree.closed.insert(key.clone());
            }
            this.tree.selected = Some(clicked.clone());
            this.keep_tree_focus(window, cx);
            cx.notify();
        }));
        let mut rows = vec![self.node_row(item, header, cx)];
        if open {
            rows.extend(children);
        }
        rows
    }

    fn request_line(
        &self,
        collection: usize,
        index: usize,
        depth: usize,
        filter: &str,
        open: &HashMap<(usize, usize), usize>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let request = &self.store.workspace().collections[collection].requests[index];
        let open = open.get(&(collection, index)).copied();
        let (name, method, dirty) = match open {
            Some(id) => {
                let draft = &self.drafts[id];
                (
                    draft.name.read(cx).value(),
                    draft.method.clone(),
                    draft.dirty,
                )
            }
            None => (
                SharedString::from(request.name.clone()),
                HttpMethod::parse(&request.method)
                    .unwrap_or_else(|_| HttpMethod(SharedString::new_static("?"))),
                false,
            ),
        };
        if !name.to_lowercase().contains(filter) {
            return None;
        }
        let item = NodeRef::Request(request.id.clone());
        let active = open.is_some_and(|id| self.active == Some(TabKey::Request(id)));
        let clicked = item.clone();
        let button = request_row(
            SharedString::from(format!("request-{collection}-{index}")),
            name,
            &method,
            depth,
            active,
            dirty,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_request(collection, index, window, cx);
            this.tree.selected = Some(clicked.clone());
            this.keep_tree_focus(window, cx);
        }));
        Some(self.node_row(item, button, cx))
    }

    /// A linha com o que o teclado e o botão direito alcançam nela.
    fn node_row(&self, node: NodeRef, button: Button, cx: &Context<Self>) -> AnyElement {
        let selected = self.tree.selected.as_ref() == Some(&node);
        let menu = self.tree.menu.as_ref().filter(|menu| menu.node == node);
        let (rename, delete, shortcut, right) =
            (node.clone(), node.clone(), node.clone(), node.clone());
        div()
            .flex()
            .flex_col()
            .rounded(px(6.))
            .when(selected, |row| row.bg(rgb(BG_ROW_HOVER)))
            .on_action(cx.listener(move |this, _: &RenameNode, window, cx| {
                this.rename_node(rename.clone(), window, cx);
            }))
            .on_action(cx.listener(move |this, _: &DeleteNode, window, cx| {
                this.delete_node(delete.clone(), window, cx);
            }))
            .on_action(cx.listener(move |this, _: &OpenNodeMenu, window, cx| {
                this.open_menu(shortcut.clone(), window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.open_menu(right.clone(), window, cx);
                }),
            )
            .child(button)
            .when_some(menu, |row, menu| row.child(self.node_menu(menu, cx)))
            .into_any_element()
    }

    fn node_menu(&self, menu: &Menu, cx: &Context<Self>) -> Deferred {
        let highlighted = menu.highlighted;
        let items = self
            .menu_items(menu)
            .into_iter()
            .enumerate()
            .map(|(position, item)| {
                let label = item.label();
                action(("menu-item", position))
                    .accessibility_label(label.clone())
                    .justify_start()
                    .flex_none()
                    .h(px(28.))
                    .px_2()
                    .text_color(rgb(TEXT))
                    .when(position == highlighted, |item| {
                        item.bg(rgb(BG_RAIL_SELECTED))
                    })
                    .child(div().min_w_0().truncate().child(label))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_item(position, window, cx);
                    }))
            });
        deferred(
            anchored().snap_to_window().child(
                div()
                    .id("node-menu")
                    .role(Role::Menu)
                    .aria_label("Ações do item")
                    .key_context(CHOICES_CONTEXT)
                    .track_focus(&self.tree.menu_focus)
                    .track_scroll(&self.tree.menu_scroll)
                    .occlude()
                    .flex()
                    .flex_col()
                    .w(px(240.))
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .p(px(6.))
                    .rounded(px(8.))
                    .bg(rgb(BG_RAISED))
                    .border_1()
                    .border_color(rgb(BORDER_STRONG))
                    .on_action(
                        cx.listener(|this, _: &PickNext, _, cx| this.highlight_item(true, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &PickPrevious, _, cx| this.highlight_item(false, cx)),
                    )
                    .on_action(cx.listener(move |this, _: &PickConfirm, window, cx| {
                        this.pick_item(highlighted, window, cx);
                    }))
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                        // O clique foi fora: o foco não fica na árvore, onde Delete agiria.
                        if this.tree.close_menu() {
                            this.focus.focus(window, cx);
                            cx.notify();
                        }
                    }))
                    .children(items),
            ),
        )
        .with_priority(1)
    }
}

fn request_row(
    id: impl Into<ElementId>,
    name: SharedString,
    method: &HttpMethod,
    depth: usize,
    selected: bool,
    dirty: bool,
) -> Button {
    action(id)
        .accessibility_label(if dirty {
            format!("{name}, com alterações não salvas").into()
        } else {
            name.clone()
        })
        .justify_start()
        .h(px(30.))
        .pl(px(8. + 18. * depth as f32))
        .pr_2()
        .gap(px(10.))
        .text_color(rgb(if selected { TEXT } else { TEXT_SECONDARY }))
        .when(selected, |button| button.bg(rgb(BG_SELECTED)))
        .child(method_label(method))
        .child(div().flex_1().min_w_0().truncate().child(name))
        .when(dirty, |button| button.child(dot(6., ACCENT)))
}

/// Índice das abas abertas por posição no arquivo, montado uma vez por renderização.
fn open_drafts(
    slots: impl IntoIterator<Item = (Option<(usize, usize)>, bool)>,
) -> HashMap<(usize, usize), usize> {
    let mut open = HashMap::new();
    for (id, (slot, removed)) in slots.into_iter().enumerate() {
        if !removed && let Some(slot) = slot {
            open.entry(slot).or_insert(id);
        }
    }
    open
}

fn tree_button(id: impl Into<ElementId>, expanded: bool, label: impl Into<SharedString>) -> Button {
    let label = label.into();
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

#[cfg(test)]
mod tests {
    use super::open_drafts;

    #[test]
    fn open_drafts_indexes_the_first_open_tab_of_each_slot() {
        let open = open_drafts([
            (Some((0, 1)), false),
            (None, false),
            (Some((0, 1)), false),
            (Some((1, 0)), false),
            (Some((1, 1)), true),
        ]);
        assert_eq!(open.get(&(0, 1)), Some(&0));
        assert_eq!(open.get(&(1, 0)), Some(&3));
        assert_eq!(open.get(&(1, 1)), None);
    }
}
