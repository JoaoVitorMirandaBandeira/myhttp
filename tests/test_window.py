import os
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from myhttp.core import Workspace
from myhttp.transport import Response


class WindowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        try:
            from myhttp.window import Application, Gdk, Gio, GLib, Gtk
            available = Gtk.init_check() and Gdk.Display.get_default() is not None
        except (ImportError, ValueError):
            available = False
        if not available:
            if os.environ.get("MYHTTP_REQUIRE_DISPLAY"):
                raise RuntimeError("O teste de interface precisa do GTK 4 e de uma sessão gráfica.")
            raise unittest.SkipTest("Sessão gráfica GTK 4 indisponível.")
        cls.Application, cls.Gio, cls.GLib = Application, Gio, GLib

    def test_window_saves_and_displays_an_http_response(self):
        from myhttp.window import get_text

        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory) / "workspace.json"
            app = self.Application()
            app.set_flags(self.Gio.ApplicationFlags.NON_UNIQUE)
            app.register()
            with patch("myhttp.window.workspace_path", return_value=data):
                app.activate()
            window = app.get_active_window()
            self.assertIsNotNone(window)
            self.addCleanup(window.destroy)

            window.name.set_text("Listar recursos")
            window.url.set_text("http://localhost:8080/items")
            window.save_request()
            self.assertEqual(Workspace.load(data).collections[0].requests[0].name, "Listar recursos")

            result = Response(200, 0.035, "HTTP/1.1 200 OK", b'{"ok": true}', "application/json")
            with patch("myhttp.window.send", return_value=result):
                window.start_request()
                limit = time.monotonic() + 3
                while window.in_flight and time.monotonic() < limit:
                    self.GLib.MainContext.default().iteration(False)
                    time.sleep(0.01)

            self.assertIn("HTTP 200", window.status.get_label())
            self.assertIn("35 ms", window.status.get_label())
            self.assertEqual(get_text(window.pretty), '{\n  "ok": true\n}')
            self.assertTrue(window.copy_button.get_sensitive())

            window.response_tabs.set_current_page(2)
            window.auth_type.set_selected(1)
            window.auth_value.set_text("simulated-token")
            denied = Response(401, 0.05, "HTTP/1.1 401 Unauthorized\nWWW-Authenticate: Bearer\n",
                              b'{"message":"token expired"}', "application/json")
            with patch("myhttp.window.send", return_value=denied):
                window.start_request()
                limit = time.monotonic() + 3
                while window.in_flight and time.monotonic() < limit:
                    self.GLib.MainContext.default().iteration(False)
                    time.sleep(0.01)
            self.assertIn("HTTP 401", window.status.get_label())
            self.assertIn("Bearer", window.auth_summary.get_label())
            self.assertIn("WWW-Authenticate", window.auth_summary.get_label())
            self.assertNotIn("simulated-token", window.auth_summary.get_label())
            self.assertEqual(window.response_tabs.get_current_page(), 0)
