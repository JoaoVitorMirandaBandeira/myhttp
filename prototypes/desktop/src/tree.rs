//! Árvore lateral de coleções, com menu de contexto e atalhos.

use std::collections::{HashMap, HashSet};

use gpui_kit::{base::Button, prelude::*, *};

use crate::{
    HttpMethod, NARROW_WIDTH, Section, TabKey, Workbench, action, adjacent_index,
    dialog::{CHOICES_CONTEXT, Dialog, NameTarget, PickConfirm, PickNext, PickPrevious},
    dot, method_label,
    store::{Change, Destination, Direction, MovedFolder, Node, NodeRef, tree_path},
    theme::*,
};

actions!(arvore, [RenameNode, DeleteNode, OpenNodeMenu]);

const TREE_CONTEXT: &str = "MyhttpTree";

pub fn bindings() -> [KeyBinding; 4] {
    let context = Some(TREE_CONTEXT);
    [
        KeyBinding::new("f2", RenameNode, context),
        KeyBinding::new("delete", DeleteNode, context),
        KeyBinding::new("menu", OpenNodeMenu, context),
        KeyBinding::new("shift-f10", OpenNodeMenu, context),
    ]
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings());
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
    Run,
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
            Self::Run => "Executar…",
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
    scroll: ScrollHandle,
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
            scroll: ScrollHandle::new(),
            closed: HashSet::new(),
        }
    }

    pub fn close_menu(&mut self) -> bool {
        self.menu.take().is_some()
    }

    pub fn reset_search(&mut self) {
        self.selected = None;
        self.scroll.scroll_to_top_of_item(0);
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

enum TreeRow<'a> {
    Folder {
        node: &'a Node,
        open: bool,
    },
    Request {
        index: usize,
        draft: Option<usize>,
        next: Option<usize>,
    },
}

struct DraggedRequest(String);

struct RequestPreview {
    method: HttpMethod,
    name: SharedString,
    offset: Point<Pixels>,
}

impl Render for RequestPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .left(self.offset.x + px(12.))
            .top(self.offset.y + px(16.))
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .w(px(220.))
            .rounded_md()
            .bg(rgb(BG_RAISED))
            .border_1()
            .border_color(rgb(ACCENT))
            .text_color(rgb(TEXT))
            .text_size(px(BASE_SIZE))
            .child(method_label(&self.method))
            .child(div().min_w_0().truncate().child(self.name.clone()))
    }
}

fn matches_request(filter: &str, name: &str, method: &str, folder: &str, url: &str) -> bool {
    let filter = filter.trim().to_lowercase();
    if filter.is_empty() {
        return true;
    }
    let compact_folder = folder.replace(" / ", "/");
    [name, method, folder, &compact_folder, url]
        .iter()
        .any(|field| field.to_lowercase().contains(&filter))
}

fn search_target(
    current: Option<usize>,
    len: usize,
    forward: Option<bool>,
    searching: bool,
) -> Option<usize> {
    match forward {
        Some(forward) => adjacent_index(current, len, forward),
        None => current.or((searching && len > 0).then_some(0)),
    }
}

/// Se a pasta recolhida `(owner, path)` tem de abrir depois de um movimento até `folder` em
/// `collection`: a raiz da coleção, as pastas que contêm o destino e o próprio destino. Uma
/// pasta de nome que só começa igual, como `A` diante de `AB`, continua recolhida.
fn opens_for_move(owner: &str, path: &str, collection: &str, folder: &str) -> bool {
    owner == collection
        && (path.is_empty()
            || folder
                .strip_prefix(path)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(" / ")))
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
                NewRequest, NewFolder, Configure, Run, Rename, Duplicate, Up, Down, Delete,
            ],
            NodeRef::Folder { .. } => vec![
                NewRequest, NewFolder, Configure, Run, Rename, Duplicate, Up, Down, MoveTo, Delete,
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
            Entry::Run => return self.open_run(node, cx),
            Entry::Delete => return self.delete_node(node, window, cx),
            Entry::Duplicate => Change::Duplicate(node),
            Entry::Up => Change::Shift(node, Direction::Up),
            Entry::Down => Change::Shift(node, Direction::Down),
            Entry::Destination(destination) => Change::Move {
                node,
                collection: destination.collection,
                folder: destination.folder,
                before: None,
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
        let rows = self.tree_rows(&filter, cx);
        let empty = rows.is_empty();
        div()
            .id("collection-tree")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.tree.scroll)
            .px(px(6.))
            .pb_3()
            .key_context(TREE_CONTEXT)
            .track_focus(&self.tree.focus)
            .on_action(|_: &crate::DismissPopup, window, cx| {
                if !cx.stop_active_drag(window) {
                    cx.propagate();
                }
            })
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
            .children(rows.into_iter().map(|(collection, depth, row)| match row {
                TreeRow::Folder { node, open } => {
                    self.folder_line(collection, node, depth, open, cx)
                }
                TreeRow::Request { index, draft, next } => {
                    self.request_line(collection, index, depth, draft, next, cx)
                }
            }))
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

    pub fn navigate_search(
        &mut self,
        forward: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        let results: Vec<_> = self
            .tree_rows(&filter, cx)
            .into_iter()
            .enumerate()
            .filter_map(|(row_index, (collection, _, row))| match row {
                TreeRow::Request { index, .. } => Some((row_index, collection, index)),
                TreeRow::Folder { .. } => None,
            })
            .collect();
        let id_of = |c: usize, i: usize| &self.store.workspace().collections[c].requests[i].id;
        let current = match self.tree.selected.as_ref() {
            Some(NodeRef::Request(id)) => results.iter().position(|&(_, c, i)| id_of(c, i) == id),
            _ => None,
        };
        let Some(&(row_index, collection, index)) =
            search_target(current, results.len(), forward, !filter.is_empty())
                .and_then(|next| results.get(next))
        else {
            return;
        };
        self.tree.selected = Some(NodeRef::Request(id_of(collection, index).clone()));
        self.tree.scroll.scroll_to_item(row_index);
        if forward.is_none() {
            self.open_request(collection, index, window, cx);
            self.focus.focus(window, cx);
        } else {
            self.section = Section::Collections;
            self.narrow_sidebar = window.viewport_size().width < px(NARROW_WIDTH);
        }
        cx.notify();
    }

    fn tree_rows(&self, filter: &str, cx: &App) -> Vec<(usize, usize, TreeRow<'_>)> {
        let drafts = open_drafts(self.drafts.iter().map(|draft| (draft.slot, draft.removed)));
        let mut rows = Vec::new();
        for (collection, node) in self.store.tree().iter().enumerate() {
            self.folder_rows(collection, node, 0, (filter, &drafts), cx, &mut rows);
        }
        rows
    }

    /// A busca abre as pastas que contêm resultados e mantém a ordem da árvore.
    fn folder_rows<'a>(
        &'a self,
        collection: usize,
        node: &'a Node,
        depth: usize,
        (filter, drafts): (&str, &HashMap<(usize, usize), usize>),
        cx: &App,
        rows: &mut Vec<(usize, usize, TreeRow<'a>)>,
    ) {
        let searching = !filter.is_empty();
        let source = &self.store.workspace().collections[collection];
        let open = searching
            || !self
                .tree
                .closed
                .contains(&(source.id.clone(), node.path.clone()));
        let start = rows.len();
        rows.push((collection, depth, TreeRow::Folder { node, open }));
        if !open {
            return;
        }
        for folder in &node.folders {
            self.folder_rows(collection, folder, depth + 1, (filter, drafts), cx, rows);
        }
        for (position, &index) in node.requests.iter().enumerate() {
            let draft = drafts.get(&(collection, index)).copied();
            let matches = !searching
                || match draft {
                    Some(id) => matches_request(
                        filter,
                        &self.drafts[id].name.read(cx).value(),
                        self.drafts[id].method.as_str(),
                        &node.path,
                        &self.drafts[id].url.read(cx).value(),
                    ),
                    None => {
                        let req = &source.requests[index];
                        matches_request(filter, &req.name, &req.method, &node.path, &req.url)
                    }
                };
            if matches {
                // A próxima irmã pode estar oculta pela busca.
                let next = node.requests.get(position + 1).copied();
                rows.push((
                    collection,
                    depth + 1,
                    TreeRow::Request { index, draft, next },
                ));
            }
        }
        if searching && rows.len() == start + 1 {
            rows.pop();
        }
    }

    pub fn request_moved(
        &mut self,
        id: String,
        collection: String,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Pelo menu, até as ancestrais do destino podem estar recolhidas.
        self.tree
            .closed
            .retain(|(owner, path)| !opens_for_move(owner, path, &collection, &folder));
        let filter = self.filter.read(cx).value();
        let rows = self.tree_rows(filter.trim(), cx);
        if let Some(row) = rows.into_iter().position(|(collection, _, row)| match row {
            TreeRow::Request { index, .. } => {
                self.store.workspace().collections[collection].requests[index].id == id
            }
            TreeRow::Folder { .. } => false,
        }) {
            self.tree.scroll.scroll_to_item(row);
        }
        self.tree.selected = Some(NodeRef::Request(id));
        self.focus_tree(window, cx);
    }

    fn request_drop(
        collection: String,
        folder: String,
        before: Option<String>,
        cx: &Context<Self>,
    ) -> impl Fn(&DraggedRequest, &mut Window, &mut App) + 'static {
        cx.listener(move |this, drag: &DraggedRequest, window, cx| {
            let change = Change::Move {
                node: NodeRef::Request(drag.0.clone()),
                collection: collection.clone(),
                folder: folder.clone(),
                before: before.clone(),
            };
            if let Err(error) = this.change(change, window, cx) {
                this.save_error = Some(error);
                cx.notify();
            }
        })
    }

    fn folder_line(
        &self,
        collection: usize,
        node: &Node,
        depth: usize,
        open: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let collection_id = &self.store.workspace().collections[collection].id;
        let key = (collection_id.clone(), node.path.clone());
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
        .drag_over::<DraggedRequest>(|style, _, _, _| {
            style
                .bg(rgb(BG_SELECTED))
                .border_1()
                .border_color(rgb(ACCENT))
        })
        .on_drop(Self::request_drop(
            collection_id.clone(),
            node.path.clone(),
            None,
            cx,
        ))
        .on_click(cx.listener(move |this, _, window, cx| {
            if !this.tree.closed.remove(&key) {
                this.tree.closed.insert(key.clone());
            }
            this.tree.selected = Some(clicked.clone());
            this.keep_tree_focus(window, cx);
            cx.notify();
        }));
        self.node_row(item, header, cx)
    }

    fn request_line(
        &self,
        collection: usize,
        index: usize,
        depth: usize,
        open: Option<usize>,
        next: Option<usize>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let source = &self.store.workspace().collections[collection];
        let request = &source.requests[index];
        // Trecho vazio no arquivo não aparece na árvore: a soltura usa a pasta que a pessoa vê.
        let folder = tree_path(&request.folder);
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
        let item = NodeRef::Request(request.id.clone());
        let active = open.is_some_and(|id| self.active == Some(TabKey::Request(id)));
        let clicked = item.clone();
        let button = request_row(
            SharedString::from(format!("request-{collection}-{index}")),
            name.clone(),
            &method,
            depth,
            active,
            dirty,
        )
        .on_drag(
            DraggedRequest(request.id.clone()),
            move |_, offset, _, cx| {
                cx.new(|_| RequestPreview {
                    method: method.clone(),
                    name: name.clone(),
                    offset,
                })
            },
        )
        .children([false, true].map(|after| {
            let anchor = if after { next } else { Some(index) };
            div()
                .absolute()
                .left_0()
                .right_0()
                .h(relative(0.5))
                .when(after, |half| half.bottom_0())
                .when(!after, |half| half.top_0())
                .drag_over::<DraggedRequest>(move |style, _, _, _| {
                    let style = style.border_color(rgb(ACCENT));
                    if after {
                        style.border_b_2()
                    } else {
                        style.border_t_2()
                    }
                })
                .on_drop(Self::request_drop(
                    source.id.clone(),
                    folder.clone(),
                    anchor.map(|i| source.requests[i].id.clone()),
                    cx,
                ))
        }))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_request(collection, index, window, cx);
            this.tree.selected = Some(clicked.clone());
            this.keep_tree_focus(window, cx);
        }));
        self.node_row(item, button, cx)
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
            .flex_none()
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
    use super::{matches_request, open_drafts, opens_for_move, search_target};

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

    #[test]
    fn busca_encontra_nome_metodo_caminho_e_url() {
        let matches = |filter| {
            matches_request(
                filter,
                "Catálogo",
                "PATCH",
                "Operações / Estoque",
                "https://example.test/v2/itens",
            )
        };
        for filter in [
            "catálogo",
            "PATCH",
            "pat",
            "operações / estoque",
            "operações/estoque",
            "example.test/v2",
            "itens",
        ] {
            assert!(matches(filter), "{filter}");
        }
        assert!(!matches("clientes"));
    }

    #[test]
    fn movimento_abre_a_raiz_e_as_pastas_do_destino_sem_abrir_as_de_nome_parecido() {
        // Destino `A / B`: abre a raiz, `A` e `A / B`, mas não `A / B / C` nem `AB`.
        let opens = |path, folder| opens_for_move("c1", path, "c1", folder);
        assert!(opens("", "A / B"));
        assert!(opens("A", "A / B"));
        assert!(opens("A / B", "A / B"));
        assert!(!opens("A / B / C", "A / B"));
        assert!(!opens("A / BC", "A / B"));
        // Destino raiz: abre só a raiz da coleção.
        assert!(opens("", ""));
        assert!(!opens("A", ""));
        // Destino `A`: `AB` continua recolhida, e `A / B` não é ancestral de `A`.
        assert!(opens("A", "A"));
        assert!(!opens("AB", "A"));
        assert!(!opens("A / B", "A"));
        assert!(!opens("A", "AB"));
        // Raiz de outra coleção não é aberta.
        assert!(!opens_for_move("c2", "", "c1", "A"));
        assert!(!opens_for_move("c2", "A", "c1", "A"));
    }

    #[test]
    fn selecao_na_busca_usa_setas_e_enter() {
        assert_eq!(search_target(None, 3, Some(true), true), Some(0));
        assert_eq!(search_target(Some(0), 3, Some(true), true), Some(1));
        assert_eq!(search_target(None, 3, Some(false), false), Some(2));
        assert_eq!(search_target(None, 3, None, true), Some(0));
        assert_eq!(search_target(Some(1), 3, None, true), Some(1));
        assert_eq!(search_target(None, 3, None, false), None);
        assert_eq!(search_target(Some(1), 3, None, false), Some(1));
        assert_eq!(search_target(None, 0, None, true), None);
    }
}
