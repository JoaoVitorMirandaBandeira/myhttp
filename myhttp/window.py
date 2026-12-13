"""Native GTK request editor."""
import copy
import json
import threading
from pathlib import Path

import gi
gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, Gio, GLib, Gtk, Pango

from .core import (AUTH_TYPES, BODY_TYPES, METHODS, Collection, Environment, Request,
                   Workspace, import_postman, prepare, validate_variables, workspace_path)
from .transport import Cancelled, send


def entry(placeholder="", value=""):
    return Gtk.Entry(placeholder_text=placeholder, text=value, hexpand=True)


def button(label, action, style=None):
    widget = Gtk.Button(label=label)
    widget.connect("clicked", lambda _: action())
    if style:
        widget.add_css_class(style)
    return widget


def scroll(child, **properties):
    widget = Gtk.ScrolledWindow(**properties)
    widget.set_child(child)
    return widget


def editor(editable=True):
    view = Gtk.TextView(monospace=True, editable=editable, wrap_mode=Gtk.WrapMode.NONE,
                        left_margin=12, right_margin=12, top_margin=10, bottom_margin=10)
    return view


def get_text(view):
    buffer = view.get_buffer()
    return buffer.get_text(*buffer.get_bounds(), True)


def set_text(view, value):
    view.get_buffer().set_text(value)


def select(widget, values):
    widget.set_model(Gtk.StringList.new(list(values)))


def selected(widget):
    item = widget.get_selected_item()
    return item.get_string() if item else ""


def label(text, style=None):
    widget = Gtk.Label(label=text, xalign=0)
    if style:
        widget.add_css_class(style)
    return widget


def panel(view, hint):
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
    note = label(hint, "dim-label")
    note.set_wrap(True)
    box.append(note)
    box.append(scroll(view, vexpand=True))
    return box


class Window(Gtk.ApplicationWindow):
    def __init__(self, app):
        super().__init__(application=app, title="myhttp", default_width=1210, default_height=800)
        self.path = workspace_path()
        self.storage_error = None
        try:
            self.workspace = Workspace.load(self.path)
        except (OSError, ValueError, TypeError, KeyError, AttributeError) as error:
            self.storage_error = str(error)
            self.workspace = Workspace()
        self.collection_id = self.workspace.collections[0].id if self.workspace.collections else ""
        self.request = Request()
        self.request_collection = None
        self.response = None
        self.in_flight = None
        self.updating = False

        titlebar = Gtk.HeaderBar()
        title = label("myhttp", "brand")
        titlebar.set_title_widget(title)
        titlebar.pack_start(button("Importar Postman", self.choose_import))
        self.environments = Gtk.DropDown()
        self.environments.set_tooltip_text("Ambiente ativo")
        self.environments.connect("notify::selected", self.change_environment)
        titlebar.pack_end(button("Ambientes", self.edit_environment))
        titlebar.pack_end(self.environments)
        self.set_titlebar(titlebar)

        sidebar = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, width_request=246)
        sidebar.add_css_class("sidebar")
        sidebar.append(label("Coleções", "section"))
        self.collections = Gtk.DropDown()
        self.collections.connect("notify::selected", self.change_collection)
        sidebar.append(self.collections)
        collection_actions = Gtk.Box(spacing=6)
        collection_actions.append(button("＋ Nova", self.new_collection))
        self.collection_settings = button("Editar coleção", self.edit_collection)
        collection_actions.append(self.collection_settings)
        sidebar.append(collection_actions)
        self.search = Gtk.SearchEntry(placeholder_text="Filtrar requisições")
        self.search.connect("search-changed", lambda _: self.render_requests())
        sidebar.append(self.search)
        self.rows = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE)
        self.rows.add_css_class("request-list")
        self.rows.connect("row-activated", self.open_request)
        sidebar.append(scroll(self.rows, vexpand=True, hscrollbar_policy=Gtk.PolicyType.NEVER))

        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, hexpand=True)
        content.add_css_class("content")
        heading = Gtk.Box(spacing=8)
        self.name = entry("Nome da requisição")
        heading.append(self.name)
        new_button = button("Nova", self.new_request, "flat")
        new_button.set_tooltip_text("Nova requisição (Ctrl+N)")
        heading.append(new_button)
        self.delete_button = button("Excluir", self.delete_request, "flat")
        heading.append(self.delete_button)
        save_button = button("Salvar", self.save_request)
        save_button.set_tooltip_text("Salvar requisição (Ctrl+S)")
        heading.append(save_button)
        content.append(heading)

        address = Gtk.Box(spacing=8)
        address.add_css_class("address")
        self.method = entry("GET", "GET")
        self.method.set_hexpand(False)
        self.method.set_width_chars(8)
        self.method.set_max_width_chars(9)
        self.method.set_completion(self.method_completion())
        self.method.add_css_class("http-method")
        self.method.set_tooltip_text("Digite um método HTTP ou escolha na lista")
        self.url = entry("https://api.exemplo.com/v1/recursos")
        self.url.add_css_class("request-url")
        self.url.connect("activate", lambda _: self.start_request())
        methods = Gtk.Box()
        methods.add_css_class("linked")
        methods.append(self.method)
        methods.append(self.method_menu())
        address.append(methods)
        address.append(self.url)
        self.send_button = button("Enviar", self.start_request, "suggested-action")
        self.send_button.set_tooltip_text("Enviar requisição (Ctrl+Enter)")
        address.append(self.send_button)
        self.cancel_button = button("Cancelar", self.cancel_request)
        self.cancel_button.set_visible(False)
        address.append(self.cancel_button)
        content.append(address)

        self.headers, self.params, self.body = (editor() for _ in range(3))
        request_tabs = Gtk.Notebook()
        request_tabs.append_page(panel(self.params, "Um parâmetro por linha no formato nome=valor."),
                                 Gtk.Label(label="Parâmetros"))
        request_tabs.append_page(panel(self.headers, "Um cabeçalho por linha no formato Nome: valor."),
                                 Gtk.Label(label="Cabeçalhos"))
        request_tabs.append_page(self.auth_panel(), Gtk.Label(label="Autenticação"))
        body_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.body_type = Gtk.DropDown.new_from_strings(BODY_TYPES)
        self.body_type.set_halign(Gtk.Align.START)
        self.body_type.connect("notify::selected", self.update_body_type)
        self.body_hint = label("", "dim-label")
        body_box.append(self.body_type)
        body_box.append(self.body_hint)
        body_box.append(scroll(self.body, vexpand=True))
        request_tabs.append_page(body_box, Gtk.Label(label="Corpo"))

        response_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        response_box.add_css_class("response-panel")
        summary = Gtk.Box(spacing=8)
        self.status = label("Resposta", "section")
        self.status.set_hexpand(True)
        summary.append(self.status)
        self.copy_button = button("Copiar", self.copy_response)
        self.export_button = button("Salvar corpo…", self.export_response)
        summary.append(self.copy_button)
        summary.append(self.export_button)
        response_box.append(summary)
        self.auth_summary = label("", "auth-summary")
        self.auth_summary.set_wrap(True)
        self.auth_summary.set_visible(False)
        response_box.append(self.auth_summary)
        response_tabs = Gtk.Notebook(vexpand=True)
        self.pretty, self.raw, self.response_headers = (editor(False) for _ in range(3))
        for view, title in ((self.pretty, "Formatado"), (self.raw, "Original"),
                            (self.response_headers, "Cabeçalhos")):
            response_tabs.append_page(scroll(view), Gtk.Label(label=title))
        self.response_tabs = response_tabs
        response_box.append(response_tabs)
        self.notice = label("", "dim-label")
        self.notice.set_wrap(True)
        self.notice.set_selectable(True)
        response_box.append(self.notice)

        self.split = Gtk.Paned(orientation=Gtk.Orientation.VERTICAL, vexpand=True, position=246,
                               wide_handle=True)
        self.split.set_start_child(request_tabs)
        self.split.set_end_child(response_box)
        self.split.set_shrink_start_child(False)
        self.split.set_shrink_end_child(False)
        content.append(self.split)
        layout_toggle = Gtk.ToggleButton(icon_name="view-dual-symbolic")
        layout_toggle.set_tooltip_text("Alternar disposição lado a lado")
        layout_toggle.connect("toggled", self.toggle_layout)
        titlebar.pack_end(layout_toggle)

        layout = Gtk.Box()
        layout.append(sidebar)
        layout.append(Gtk.Separator(orientation=Gtk.Orientation.VERTICAL))
        layout.append(content)
        self.set_child(layout)
        self.shortcut("send", self.start_request, "<Primary>Return")
        self.shortcut("save", self.save_request, "<Primary>s")
        self.shortcut("new", self.new_request, "<Primary>n")
        self.connect("close-request", self.close_window)
        self.refresh_workspace()
        self.load_request(Request())
        self.reset_response()
        if self.storage_error:
            self.feedback(f"Falha ao abrir o workspace. {self.storage_error}", True)
        self.url.grab_focus()

    def shortcut(self, name, action, accelerator):
        item = Gio.SimpleAction.new(name, None)
        item.connect("activate", lambda *_: action())
        self.add_action(item)
        self.get_application().set_accels_for_action(f"win.{name}", [accelerator])

    def method_completion(self):
        model = Gtk.ListStore(str)
        for method in METHODS:
            model.append([method])
        completion = Gtk.EntryCompletion(model=model, text_column=0)
        return completion

    def method_menu(self):
        menu = Gtk.MenuButton(icon_name="pan-down-symbolic")
        menu.set_tooltip_text("Selecionar método HTTP")
        menu.update_property([Gtk.AccessibleProperty.LABEL], ["Selecionar método HTTP"])
        popup = Gtk.Popover()
        choices = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        choices.add_css_class("method-menu")

        def choose(method):
            self.method.set_text(method)
            popup.popdown()
            self.url.grab_focus()

        for method in METHODS:
            choices.append(button(method, lambda value=method: choose(value), "flat"))
        popup.set_child(choices)
        menu.set_popover(popup)
        return menu

    def toggle_layout(self, button):
        side_by_side = button.get_active()
        self.split.set_orientation(Gtk.Orientation.HORIZONTAL if side_by_side
                                   else Gtk.Orientation.VERTICAL)
        size = self.split.get_width() if side_by_side else self.split.get_height()
        self.split.set_position(size // 2 if size > 0 else 246)

    def auth_panel(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.auth_type = Gtk.DropDown.new_from_strings(AUTH_TYPES)
        self.auth_type.set_halign(Gtk.Align.START)
        self.auth_type.connect("notify::selected", self.update_auth)
        self.auth_name = entry()
        self.auth_value = entry()
        self.auth_value.set_visibility(False)
        self.auth_value.set_input_purpose(Gtk.InputPurpose.PASSWORD)
        box.append(self.auth_type)
        box.append(self.auth_name)
        box.append(self.auth_value)
        box.append(label("Use {{variavel}} para referenciar valores de um ambiente.", "dim-label"))
        return box

    def update_auth(self, *_):
        mode = selected(self.auth_type)
        self.auth_name.set_visible(mode in AUTH_TYPES[2:])
        self.auth_name.set_placeholder_text("Usuário" if mode == "Basic" else "Nome da chave")
        self.auth_value.set_visible(mode != "Nenhuma")
        self.auth_value.set_placeholder_text({"Basic": "Senha", "Bearer": "Token"}.get(mode, "Valor"))

    def update_body_type(self, *_):
        mode = selected(self.body_type)
        self.body.set_editable(mode != "Nenhum")
        self.body_hint.set_label("Um campo por linha no formato nome=valor." if mode == "Formulário" else "")
        self.body_hint.set_visible(mode == "Formulário")

    def feedback(self, message, error=False):
        self.notice.set_label(message)
        self.notice.remove_css_class("failure")
        if error:
            self.notice.add_css_class("failure")

    def apply_workspace(self, candidate):
        if self.storage_error:
            self.feedback(f"O workspace precisa ser recuperado antes de salvar. {self.storage_error}", True)
            return False
        try:
            candidate.save(self.path)
        except (OSError, ValueError) as error:
            self.feedback(f"Falha ao salvar. {error}", True)
            return False
        self.workspace = candidate
        return True

    def refresh_workspace(self):
        self.updating = True
        collections = self.workspace.collections
        select(self.collections, [item.name for item in collections])
        for index, collection in enumerate(collections):
            if collection.id == self.collection_id:
                self.collections.set_selected(index)
                break
        environments = self.workspace.environments
        select(self.environments, ["Sem ambiente", *(item.name for item in environments)])
        self.environments.set_selected(0)
        for index, environment in enumerate(environments, 1):
            if environment.id == self.workspace.active_environment:
                self.environments.set_selected(index)
                break
        self.updating = False
        self.render_requests()

    def change_environment(self, *_):
        index = self.environments.get_selected()
        if self.updating or index > len(self.workspace.environments):
            return
        candidate = copy.deepcopy(self.workspace)
        candidate.active_environment = candidate.environments[index - 1].id if index else ""
        if not self.apply_workspace(candidate):
            self.refresh_workspace()

    def change_collection(self, *_):
        index = self.collections.get_selected()
        if not self.updating and index < len(self.workspace.collections):
            self.collection_id = self.workspace.collections[index].id
            self.render_requests()

    def collection(self, wanted, workspace=None):
        return next((item for item in (workspace or self.workspace).collections if item.id == wanted), None)

    def render_requests(self):
        while child := self.rows.get_first_child():
            self.rows.remove(child)
        collection = self.collection(self.collection_id)
        term = self.search.get_text().casefold()
        self.collection_settings.set_sensitive(collection is not None)
        if not collection:
            return
        for request in collection.requests:
            if term not in f"{request.method} {request.name} {request.folder} {request.url}".casefold():
                continue
            row = Gtk.ListBoxRow()
            row.request = request
            row.collection_id = collection.id
            line = Gtk.Box(spacing=9)
            method = label(request.method, "method")
            method.add_css_class(request.method.lower() if request.method in METHODS else "custom")
            line.append(method)
            description = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True)
            if request.folder:
                dirname = label(request.folder, "dim-label")
                dirname.set_max_width_chars(22)
                dirname.set_ellipsize(Pango.EllipsizeMode.END)
                description.append(dirname)
            title = label(request.name)
            title.set_max_width_chars(22)
            title.set_ellipsize(Pango.EllipsizeMode.END)
            description.append(title)
            line.append(description)
            row.set_child(line)
            if request.id == self.request.id:
                row.add_css_class("current")
            self.rows.append(row)
        if not self.rows.get_first_child():
            empty = label("Nenhuma requisição encontrada" if term else "Coleção vazia", "dim-label")
            empty.set_wrap(True)
            row = Gtk.ListBoxRow(activatable=False)
            row.set_child(empty)
            self.rows.append(row)

    def draft(self):
        return Request(self.name.get_text(), self.method.get_text(), self.url.get_text(),
                       get_text(self.headers), get_text(self.params), selected(self.body_type),
                       get_text(self.body), selected(self.auth_type), self.auth_name.get_text(),
                       self.auth_value.get_text(), self.request.folder, self.request.id)

    def load_request(self, request, collection_id=None):
        self.request, self.request_collection = request, collection_id
        self.name.set_text(request.name)
        self.method.set_text(request.method)
        self.url.set_text(request.url)
        set_text(self.headers, request.headers)
        set_text(self.params, request.params)
        set_text(self.body, request.body)
        self.body_type.set_selected(BODY_TYPES.index(request.body_type))
        self.auth_type.set_selected(AUTH_TYPES.index(request.auth_type))
        self.auth_name.set_text(request.auth_name)
        self.auth_value.set_text(request.auth_value)
        self.update_auth()
        self.update_body_type()
        self.delete_button.set_sensitive(collection_id is not None)
        self.render_requests()

    def confirm(self, title, message, action, accept="Descartar"):
        dialog = Gtk.MessageDialog(transient_for=self, modal=True, text=title, secondary_text=message)
        dialog.add_button("Cancelar", Gtk.ResponseType.CANCEL)
        dialog.add_button(accept, Gtk.ResponseType.ACCEPT)
        dialog.set_default_response(Gtk.ResponseType.CANCEL)

        def response(widget, result):
            widget.destroy()
            if result == Gtk.ResponseType.ACCEPT:
                action()

        dialog.connect("response", response)
        dialog.present()

    def switch_request(self, request, collection_id=None):
        def switch():
            self.cancel_request()
            self.in_flight = None
            self.load_request(request, collection_id)
            self.reset_response()
            self.url.grab_focus()
        if self.draft() != self.request:
            self.confirm("Descartar alterações?", "A requisição atual tem alterações pendentes.", switch)
        else:
            switch()

    def new_request(self):
        self.switch_request(Request())

    def open_request(self, _, row):
        if hasattr(row, "request") and row.request.id != self.request.id:
            self.switch_request(row.request, row.collection_id)

    def close_window(self, *_):
        if self.draft() != self.request:
            def close():
                self.cancel_request()
                self.in_flight = None
                self.destroy()
            self.confirm("Descartar alterações?", "A requisição atual tem alterações pendentes.", close)
            return True
        self.cancel_request()
        self.in_flight = None
        return False

    def save_request(self):
        request = self.draft()
        request.name = request.name.strip()
        request.url = request.url.strip()
        request.method = request.method.strip().upper()
        if not request.url or not request.method:
            self.feedback("Informe o método e a URL para salvar.", True)
            return
        if not request.name:
            request.name = request.url
        candidate = copy.deepcopy(self.workspace)
        collection = self.collection(self.request_collection or self.collection_id, candidate)
        if not collection:
            self.feedback("Crie uma coleção para salvar a requisição.", True)
            return
        existing = next((i for i, item in enumerate(collection.requests) if item.id == request.id), None)
        if existing is None:
            collection.requests.append(request)
        else:
            collection.requests[existing] = request
        if self.apply_workspace(candidate):
            self.collection_id = collection.id
            self.refresh_workspace()
            self.load_request(request, collection.id)
            self.feedback(f"Salva em {collection.name}.")

    def delete_request(self):
        if not self.request_collection:
            return

        def remove():
            candidate = copy.deepcopy(self.workspace)
            collection = self.collection(self.request_collection, candidate)
            collection.requests = [item for item in collection.requests if item.id != self.request.id]
            if self.apply_workspace(candidate):
                self.cancel_request()
                self.in_flight = None
                self.load_request(Request())
                self.reset_response()
                self.feedback("Requisição excluída.")

        self.confirm("Excluir a requisição?", self.request.name, remove, "Excluir")

    def form_dialog(self, title, form, submit, delete=None):
        dialog = Gtk.Dialog(title=title, modal=True, transient_for=self, default_width=450)
        dialog.add_button("Cancelar", Gtk.ResponseType.CANCEL)
        if delete:
            dialog.add_button("Excluir", Gtk.ResponseType.REJECT)
        dialog.add_button("Salvar", Gtk.ResponseType.ACCEPT)
        dialog.set_default_response(Gtk.ResponseType.ACCEPT)
        form.add_css_class("dialog-form")
        error = label("", "failure")
        error.set_wrap(True)
        form.append(error)
        dialog.get_content_area().append(form)

        def respond(widget, result):
            try:
                if result == Gtk.ResponseType.ACCEPT:
                    submit()
                elif result == Gtk.ResponseType.REJECT and delete:
                    delete()
            except ValueError as problem:
                error.set_label(str(problem))
                return
            widget.destroy()

        dialog.connect("response", respond)
        dialog.present()

    def new_collection(self):
        self.collection_form()

    def edit_collection(self):
        item = self.collection(self.collection_id)
        if item:
            self.collection_form(item)

    def read_variables(self, view):
        try:
            variables = json.loads(get_text(view))
        except json.JSONDecodeError as error:
            raise ValueError(f"JSON inválido na linha {error.lineno}.") from error
        validate_variables(variables)
        return variables

    def collection_form(self, current=None):
        form = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        name = entry("Nome da coleção", current.name if current else "")
        values = editor()
        set_text(values, json.dumps(current.variables if current else {}, ensure_ascii=False, indent=2))
        form.append(name)
        form.append(label('Variáveis em JSON, por exemplo { "baseUrl": "http://localhost:8080" }.',
                          "dim-label"))
        form.append(scroll(values, min_content_height=175))

        def submit():
            value = name.get_text().strip()
            if not value:
                raise ValueError("Informe o nome da coleção.")
            variables = self.read_variables(values)
            candidate = copy.deepcopy(self.workspace)
            if current:
                collection = self.collection(current.id, candidate)
                collection.name, collection.variables = value, variables
            else:
                collection = Collection(value, variables=variables)
                candidate.collections.append(collection)
            if not self.apply_workspace(candidate):
                raise ValueError(self.notice.get_label())
            self.collection_id = collection.id
            self.refresh_workspace()
            self.feedback(f"Coleção salva. {value}")

        self.form_dialog("Editar coleção" if current else "Nova coleção", form, submit)

    def edit_environment(self):
        environments = self.workspace.environments
        form = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        picker = Gtk.DropDown.new_from_strings(["Novo ambiente", *(env.name for env in environments)])
        form.append(picker)
        name = entry("Nome do ambiente")
        form.append(name)
        values = editor()
        form.append(label("Variáveis em JSON, por exemplo { \"baseUrl\": \"http://localhost:8080\" }.",
                          "dim-label"))
        form.append(scroll(values, min_content_height=175))

        def load(*_):
            index = picker.get_selected()
            env = environments[index - 1] if index else Environment("")
            name.set_text(env.name)
            set_text(values, json.dumps(env.variables, ensure_ascii=False, indent=2))

        picker.connect("notify::selected", load)
        picker.set_selected(self.environments.get_selected())
        load()

        def submit():
            value = name.get_text().strip()
            if not value:
                raise ValueError("Informe o nome do ambiente.")
            variables = self.read_variables(values)
            candidate = copy.deepcopy(self.workspace)
            index = picker.get_selected()
            if index:
                env = candidate.environments[index - 1]
                env.name, env.variables = value, variables
            else:
                env = Environment(value, variables)
                candidate.environments.append(env)
            candidate.active_environment = env.id
            if not self.apply_workspace(candidate):
                raise ValueError(self.notice.get_label())
            self.refresh_workspace()
            self.feedback(f"Ambiente salvo. {value}")

        def delete():
            index = picker.get_selected()
            if not index:
                raise ValueError("Selecione um ambiente existente para excluir.")
            candidate = copy.deepcopy(self.workspace)
            removed = candidate.environments.pop(index - 1)
            if candidate.active_environment == removed.id:
                candidate.active_environment = ""
            if not self.apply_workspace(candidate):
                raise ValueError(self.notice.get_label())
            self.refresh_workspace()
            self.feedback("Ambiente excluído.")

        self.form_dialog("Ambientes", form, submit, delete)

    def choose_file(self, title, action, callback, filename=None):
        dialog = Gtk.FileChooserNative(title=title, transient_for=self, modal=True, action=action,
                                       accept_label="Importar" if action == Gtk.FileChooserAction.OPEN else "Salvar")
        if filename:
            dialog.set_current_name(filename)

        def respond(picker, result):
            if result == Gtk.ResponseType.ACCEPT:
                file = picker.get_file()
                path = file.get_path() if file else None
                if path:
                    callback(Path(path))
                else:
                    self.feedback("Selecione um arquivo local.", True)
            picker.destroy()
        dialog.connect("response", respond)
        dialog.show()

    def choose_import(self):
        self.choose_file("Importar coleção ou ambiente", Gtk.FileChooserAction.OPEN, self.import_file)

    def import_file(self, path):
        try:
            with path.open("r", encoding="utf-8-sig") as stream:
                item, notes = import_postman(json.load(stream))
        except (OSError, ValueError, RecursionError, AttributeError, TypeError, KeyError) as error:
            self.feedback(f"Falha na importação. {error}", True)
            return
        candidate = copy.deepcopy(self.workspace)
        if isinstance(item, Collection):
            candidate.collections.append(item)
            message = f"{len(item.requests)} requisição(ões) importadas em {item.name}."
        else:
            candidate.environments.append(item)
            candidate.active_environment = item.id
            message = f"Ambiente importado. {item.name}"
        if self.apply_workspace(candidate):
            if isinstance(item, Collection):
                self.collection_id = item.id
            self.refresh_workspace()
            if notes:
                message += " Recursos ignorados na importação: " + ", ".join(sorted(notes)) + "."
            self.feedback(message)

    def reset_response(self):
        self.response = None
        self.status.set_label("Resposta")
        self.status.remove_css_class("success")
        self.status.remove_css_class("failure")
        self.status.remove_css_class("status-badge")
        self.auth_summary.set_visible(False)
        for view in (self.pretty, self.raw, self.response_headers):
            set_text(view, "")
        self.copy_button.set_sensitive(False)
        self.export_button.set_sensitive(False)
        self.send_button.set_visible(True)
        self.cancel_button.set_visible(False)
        self.feedback("")

    def start_request(self):
        if self.in_flight:
            return
        collection = self.collection(self.request_collection or self.collection_id)
        variables = dict(collection.variables) if collection else {}
        environment = "Sem ambiente ativo"
        for env in self.workspace.environments:
            if env.id == self.workspace.active_environment:
                variables.update(env.variables)
                environment = f"Ambiente: {env.name}"
                break
        try:
            draft = self.draft()
            request = prepare(draft, variables)
        except (ValueError, UnicodeError) as error:
            self.feedback(str(error), True)
            return
        auth = f"Autenticação configurada: {draft.auth_type}"
        if draft.auth_type == "Nenhuma":
            manual = any(name.lower() == "authorization" for name, _ in request.headers)
            auth = "Authorization definido em Cabeçalhos" if manual else "Sem esquema na aba Autenticação"
        context = f"{environment}   ·   {auth}"
        self.reset_response()
        self.status.set_label("Enviando…")
        self.send_button.set_visible(False)
        self.cancel_button.set_visible(True)
        self.cancel_button.set_sensitive(True)
        cancelled = self.in_flight = threading.Event()

        def worker():
            try:
                response = send(request, cancelled)
                preview = response.preview()
                GLib.idle_add(self.finish_request, cancelled, response, preview, None, context)
            except Cancelled:
                GLib.idle_add(self.finish_request, cancelled, None, None, None)
            except (OSError, ValueError, RuntimeError) as error:
                GLib.idle_add(self.finish_request, cancelled, None, None, str(error))
        threading.Thread(target=worker).start()

    def cancel_request(self):
        if self.in_flight:
            self.in_flight.set()
            self.cancel_button.set_sensitive(False)

    def finish_request(self, cancelled, response, preview, error, context=""):
        if cancelled is not self.in_flight:
            return
        self.in_flight = None
        self.reset_response()
        if cancelled.is_set():
            self.status.set_label("Requisição cancelada")
        elif error:
            self.status.set_label("Falha de transporte")
            self.feedback(error, True)
        elif response:
            self.response = response
            self.status.set_label(
                f"HTTP {response.status}   ·   {response.seconds * 1000:.0f} ms   ·   {len(response.body):,} B"
            )
            self.status.add_css_class("success" if 200 <= response.status < 300 else
                                      "failure" if response.status >= 400 else "section")
            self.status.add_css_class("status-badge")
            raw, pretty, clipped = preview
            set_text(self.pretty, pretty if pretty is not None else raw or "")
            set_text(self.raw, raw or "")
            set_text(self.response_headers, response.headers.replace("\x00", "�"))
            self.copy_button.set_sensitive(True)
            self.export_button.set_sensitive(True)
            if response.status in (401, 403):
                state = "Não autorizado" if response.status == 401 else "Acesso negado"
                challenge = "   ·   Consulte WWW-Authenticate em Cabeçalhos" if (
                    response.has_header("WWW-Authenticate")
                ) else ""
                self.auth_summary.set_label(f"{state}   ·   {context}{challenge}")
                self.auth_summary.set_visible(True)
                self.response_tabs.set_current_page(0 if raw else 2)
            if raw is None:
                self.feedback("Resposta binária ou codificação desconhecida. Use Salvar corpo para abrir o arquivo.")
            elif clipped:
                self.feedback("Prévia limitada a 512 KiB. Salvar corpo inclui a resposta completa.")
            elif not response.body:
                self.feedback("A resposta veio sem corpo.")

    def copy_response(self):
        views = (self.pretty, self.raw, self.response_headers)
        self.get_clipboard().set(get_text(views[self.response_tabs.get_current_page()]))
        self.feedback("Conteúdo da aba copiado.")

    def export_response(self):
        if not self.response:
            return
        body = self.response.body
        def write(path):
            try:
                path.write_bytes(body)
            except OSError as error:
                self.feedback(f"Falha ao salvar o corpo. {error}", True)
            else:
                self.feedback(f"Corpo salvo em {path.name}.")
        self.choose_file("Salvar corpo da resposta", Gtk.FileChooserAction.SAVE, write, "resposta")


class Application(Gtk.Application):
    def __init__(self):
        super().__init__(application_id="io.github.myhttp.App")

    def do_activate(self):
        window = self.get_active_window()
        if window is None:
            provider = Gtk.CssProvider()
            provider.load_from_path(str(Path(__file__).with_name("style.css")))
            Gtk.StyleContext.add_provider_for_display(
                Gdk.Display.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION,
            )
            window = Window(self)
        window.present()
