from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import urllib.parse
import urllib.request

from tools import smoke_desktop as sd


class FakeOpenSession:
    def __init__(self, driver, workspace_path, scale, timeout_s):
        self.driver = driver
        self.workspace_path = Path(workspace_path)
        self.scale = scale
        self.timeout_s = timeout_s
        self.presses = []
        self.closed = False

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.closed = True
        return False

    def check_alive(self, _phase):
        pass

    def focus_window(self):
        pass

    def press(self, keystroke, pause_s=0.0):
        self.presses.append(keystroke)
        if keystroke != "ctrl+s":
            return
        try:
            document = json.loads(self.workspace_path.read_text(encoding="utf-8"))
        except ValueError:
            return
        if self.driver.mutate_open_save is not None:
            self.driver.mutate_open_save(document)
        sd.write_private_bytes(
            self.workspace_path,
            (json.dumps(document, ensure_ascii=False) + "\n").encode("utf-8"),
        )

    def measurement(self, screenshot_path=None):
        shot_bytes = None
        if screenshot_path is not None:
            screenshot_path.parent.mkdir(parents=True, exist_ok=True)
            payload = sd.PNG_SIGNATURE + b"fake-png"
            screenshot_path.write_bytes(payload)
            shot_bytes = len(payload)
        return sd.WindowMeasurement(
            "0x330001", sd.EXPECTED_TITLE, 321.0, 220_000, 225_000, shot_bytes
        )


class FakeDriver:
    instances = []

    def __init__(self, behavior=None, mutate_open_save=None):
        self.behavior, self.mutate_open_save = behavior, mutate_open_save
        self.entered, self.closed, self.calls = False, False, []
        self.open_sessions = []
        FakeDriver.instances.append(self)

    def __enter__(self):
        self.entered = True
        return self

    def __exit__(self, *_exc):
        self.closed = True
        return False

    def open_keyboard_session(self, binary, workspace_path, sandbox_dir, scale=1, timeout_s=sd.DEFAULT_TIMEOUT_S):
        session = FakeOpenSession(self, workspace_path, scale, timeout_s)
        self.open_sessions.append(session)
        return session

    def open_window(self, binary, workspace_path, sandbox_dir, screenshot_path=None, diagnostic_screenshot_path=None, timeout_s=sd.DEFAULT_TIMEOUT_S):
        idx = len(self.calls)
        self.calls.append({"workspace_path": workspace_path, "screenshot_path": screenshot_path})
        if self.behavior is not None:
            res = self.behavior(idx, workspace_path, sandbox_dir, screenshot_path)
            if res is not None:
                return res
        shot_bytes = None
        if screenshot_path is not None:
            screenshot_path.parent.mkdir(parents=True, exist_ok=True)
            payload = sd.PNG_SIGNATURE + b"fake-png"
            screenshot_path.write_bytes(payload)
            shot_bytes = len(payload)
        return sd.WindowMeasurement("0x200003", sd.EXPECTED_TITLE, 1200.0 + idx * 25.0, 230_000, 235_000, shot_bytes)


def _fake_xwd(byte, signal_rgb=None):
    fields = [0] * 25
    fields[0], fields[1], fields[2], fields[3], fields[4], fields[5] = 100, 7, 2, 32, 2048, 1
    fields[11], fields[12] = 32, 2048 * 4
    fields[13], fields[14], fields[15], fields[16] = 4, 0xFF0000, 0xFF00, 0xFF
    pixels = bytearray([byte]) * (2048 * 4)
    if signal_rgb is not None:
        red, green, blue = (signal_rgb >> 16) & 0xFF, (signal_rgb >> 8) & 0xFF, signal_rgb & 0xFF
        raw = bytes([blue, green, red, 0xFF])
        for offset in range(0, 64 * 4, 4):
            pixels[offset : offset + 4] = raw
    return struct.pack(">25I", *fields) + bytes(pixels)


class FakeKeyboardSession:
    def __init__(
        self, workspace_path, scale, events, mutate_on_type=False, save_workspace=True,
        mutate_first_on_save=False, send_http=True, response_error=False,
    ):
        self.workspace_path = workspace_path
        self.scale = scale
        self.events = events
        self.mutate_on_type = mutate_on_type
        self.save_workspace = save_workspace
        self.mutate_first_on_save = mutate_first_on_save
        self.send_http = send_http
        self.response_error = response_error
        self.typed_url = None
        self.body_draft = None
        self.frame_byte = 0x11
        self.window_id = "0x300001"
        self.title = sd.EXPECTED_TITLE
        self.sent = self.closed = False

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.closed = True
        return False

    def check_alive(self, _phase):
        pass

    def focus_window(self):
        self.events.append((self.scale, "focus"))

    def _advance_screen(self):
        self.frame_byte = 0x11 + ((self.frame_byte - 0x11 + 1) % 200)

    def press(self, keystroke, pause_s=0.0):
        self.events.append((self.scale, "press", keystroke))
        self._advance_screen()
        if keystroke == "Tab" and self.body_draft is not None:
            self.body_draft += "    "
        elif keystroke == "ctrl+s":
            if self.save_workspace:
                document = json.loads(self.workspace_path.read_text(encoding="utf-8"))
                if self.body_draft is not None:
                    document["collections"][0]["requests"][2]["body"] = self.body_draft
                else:
                    document["collections"][0]["requests"][1]["url"] = self.typed_url or sd.KEYBOARD_NEW_URL
                    if self.mutate_first_on_save:
                        document["collections"][0]["requests"][0]["url"] = "http://127.0.0.1:9/alterada"
                sd.write_private_json(self.workspace_path, document)
        elif keystroke == "ctrl+Return":
            self.sent = True
            if self.send_http and self.body_draft is not None:
                origin = urllib.parse.urlsplit(self.typed_url or sd.KEYBOARD_NEW_URL)
                body_url = f"{origin.scheme}://{origin.netloc}{sd.KEYBOARD_BODY_PATH}"
                body_request = urllib.request.Request(
                    body_url, data=self.body_draft.encode("utf-8"), method="POST"
                )
                opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
                with opener.open(body_request, timeout=5) as response:
                    response.read()
            elif self.send_http and self.typed_url:
                opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
                with opener.open(self.typed_url, timeout=5) as response:
                    response.read()

    def type_text(self, text, delay_ms=sd.KEYBOARD_TYPE_DELAY_MS, pause_s=0.0):
        self.events.append((self.scale, "type", text))
        self._advance_screen()
        if text == sd.KEYBOARD_BODY_PREFIX:
            self.body_draft = text
        elif self.body_draft is not None:
            self.body_draft += text
        if text.startswith("http://127.0.0.1:"):
            self.typed_url = text
        if self.mutate_on_type and text.startswith("http://127.0.0.1:"):
            document = json.loads(self.workspace_path.read_text(encoding="utf-8"))
            document["collections"][0]["requests"][1]["url"] = text
            sd.write_private_json(self.workspace_path, document)

    def pause(self, _seconds):
        pass

    def capture_xwd(self):
        signal_rgb = None
        if self.sent:
            signal_rgb = 0x3D1D26 if self.response_error else sd.KEYBOARD_SUCCESS_BG
        return _fake_xwd(self.frame_byte, signal_rgb), ""

    def screenshot(self, destination):
        destination.parent.mkdir(parents=True, exist_ok=True)
        payload = sd.PNG_SIGNATURE + b"fake-png"
        destination.write_bytes(payload)
        return len(payload)


class FakeCurlSession:
    def __init__(self, workspace_path, driver):
        self.workspace_path = Path(workspace_path)
        self.driver = driver
        self.document = json.loads(self.workspace_path.read_text(encoding="utf-8"))
        self.frame_byte = 0x11
        self.window_id = "0x310001"
        self.title = sd.EXPECTED_TITLE
        self.pasted = False
        self.closed = False

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.closed = True
        return False

    def check_alive(self, _phase):
        pass

    def focus_window(self):
        pass

    def _advance(self):
        self.frame_byte = 0x11 + ((self.frame_byte - 0x11 + 1) % 200)

    def press(self, keystroke, pause_s=0.0):
        self._advance()
        if keystroke == "ctrl+v" and self.driver.clipboard == sd.IMPORT_COMMAND:
            request = {
                "id": "imported-1",
                "name": "Requisição importada",
                **sd.IMPORT_EXPECTED,
                "params": "",
                "auth_type": "Nenhuma",
                "auth_name": "",
                "auth_value": "",
                "folder": "",
            }
            self.document["collections"][0]["requests"].append(request)
            self.pasted = True
        elif keystroke == "ctrl+s" and self.pasted:
            if self.driver.mutate_import_saved is not None:
                self.driver.mutate_import_saved(self.document)
            sd.write_private_json(self.workspace_path, self.document)

    def type_text(self, text, delay_ms=sd.KEYBOARD_TYPE_DELAY_MS, pause_s=0.0):
        self._advance()

    def capture_xwd(self):
        return _fake_xwd(self.frame_byte), ""

    def screenshot(self, destination):
        destination.parent.mkdir(parents=True, exist_ok=True)
        payload = sd.PNG_SIGNATURE + b"fake-png"
        destination.write_bytes(payload)
        return len(payload)


class FakeImportDriver(FakeDriver):
    def __init__(self, missing_clipboard=False, mutate_import_saved=None):
        super().__init__()
        self.missing_clipboard = missing_clipboard
        self.mutate_import_saved = mutate_import_saved
        self.required_keyboard = 0
        self.required_clipboard = 0
        self.clipboard = None
        self.sessions = []

    def require_keyboard(self):
        self.required_keyboard += 1

    def require_clipboard(self):
        self.required_clipboard += 1
        if self.missing_clipboard:
            raise RuntimeError("Ferramentas gráficas ausentes para colar texto: xclip.")

    def set_clipboard(self, text):
        self.clipboard = text

    def open_keyboard_session(self, binary, workspace_path, sandbox_dir, scale=1, timeout_s=sd.DEFAULT_TIMEOUT_S):
        session = FakeCurlSession(workspace_path, self)
        self.sessions.append(session)
        return session


class FakeRecoverSession:
    def __init__(self, workspace_path, corrupt_backup=False, mutate_migrated=None, block_save=False):
        self.workspace_path = Path(workspace_path)
        self.corrupt_backup = corrupt_backup
        self.mutate_migrated = mutate_migrated
        self.block_save = block_save
        self.frame_byte = 0x21
        self.window_id = "0x320001"
        self.title = sd.EXPECTED_TITLE
        self.saved = False
        self.closed = False

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.closed = True
        return False

    def check_alive(self, _phase):
        pass

    def focus_window(self):
        pass

    def _advance(self):
        self.frame_byte = 0x21 + ((self.frame_byte - 0x21 + 1) % 200)

    def press(self, keystroke, pause_s=0.0):
        self._advance()
        if keystroke == "ctrl+s":
            if self.block_save:
                return
            original = self.workspace_path.read_bytes()
            backup = Path(str(self.workspace_path) + ".v1.bak")
            payload = original + b"corrompido" if self.corrupt_backup else original
            sd.write_private_bytes(backup, payload)
            document = json.loads(original.decode("utf-8"))
            document["version"] = 2
            if self.mutate_migrated is not None:
                self.mutate_migrated(document)
            sd.write_private_json(self.workspace_path, document)
            self.saved = True

    def type_text(self, text, delay_ms=sd.KEYBOARD_TYPE_DELAY_MS, pause_s=0.0):
        self._advance()

    def capture_xwd(self):
        return _fake_xwd(self.frame_byte), ""

    def screenshot(self, destination):
        destination.parent.mkdir(parents=True, exist_ok=True)
        payload = sd.PNG_SIGNATURE + b"fake-png"
        destination.write_bytes(payload)
        return len(payload)


class FakeRecoverDriver(FakeDriver):
    def __init__(self, corrupt_backup=False, mutate_migrated=None, block_restored_save=False):
        super().__init__()
        self.corrupt_backup = corrupt_backup
        self.mutate_migrated = mutate_migrated
        self.block_restored_save = block_restored_save
        self.required_keyboard = 0
        self.sessions = []

    def require_keyboard(self):
        self.required_keyboard += 1

    def open_keyboard_session(self, binary, workspace_path, sandbox_dir, scale=1, timeout_s=sd.DEFAULT_TIMEOUT_S):
        block_save = self.block_restored_save and bool(self.sessions)
        session = FakeRecoverSession(
            workspace_path, corrupt_backup=self.corrupt_backup,
            mutate_migrated=self.mutate_migrated, block_save=block_save,
        )
        self.sessions.append(session)
        return session


class FakeKeyboardDriver(FakeDriver):
    def __init__(
        self, mutate_on_type=False, save_workspace=True, missing_xdotool=False,
        mutate_first_on_save=False, send_http=True, response_error=False,
    ):
        super().__init__()
        self.events = []
        self.sessions = []
        self.required = 0
        self.mutate_on_type = mutate_on_type
        self.save_workspace = save_workspace
        self.missing_xdotool = missing_xdotool
        self.mutate_first_on_save = mutate_first_on_save
        self.send_http = send_http
        self.response_error = response_error

    def require_keyboard(self):
        self.required += 1
        if self.missing_xdotool:
            raise RuntimeError("Ferramentas gráficas ausentes para o modo teclado: xdotool.")

    def open_keyboard_session(self, binary, workspace_path, sandbox_dir, scale=1, timeout_s=sd.DEFAULT_TIMEOUT_S):
        session = FakeKeyboardSession(
            Path(workspace_path), scale, self.events,
            mutate_on_type=self.mutate_on_type, save_workspace=self.save_workspace,
            mutate_first_on_save=self.mutate_first_on_save, send_http=self.send_http,
            response_error=self.response_error,
        )
        self.sessions.append(session)
        return session


def _write_script(path, body):
    path.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
    path.chmod(0o755)
    return str(path)


def _make_fake_toolchain(root, xwd_body):
    bin_dir, marker = root / "fake-bin", root / "window-mapped"
    bin_dir.mkdir(exist_ok=True)
    return {
        "xvfb": _write_script(bin_dir / "Xvfb", "import os, sys, time\nfd = int(sys.argv[sys.argv.index('-displayfd') + 1])\nos.write(fd, b'77\\n'); os.close(fd); time.sleep(30)\n"),
        "xwininfo": _write_script(
            bin_dir / "xwininfo",
            "from pathlib import Path\nimport sys\n"
            "if '-tree' in sys.argv:\n    print('  Root window id: 0x3a6 (the root window) (has no name)')\n"
            f"    if Path({str(marker)!r}).exists(): print('     0x200003 \"myhttp\": (\"myhttp\" \"myhttp\")  1440x900+0+0  +0+0')\n"
            "else:\n    print('xwininfo: Window id: 0x200003 \"myhttp\"\\n  Width: 1440\\n  Height: 900\\n  Map State: IsViewable')\n",
        ),
        "xprop": _write_script(bin_dir / "xprop", "print('_NET_WM_NAME(UTF8_STRING) = \"myhttp\"\\n_NET_WM_PID: not found.')\n"),
        "xwd": _write_script(bin_dir / "xwd", xwd_body),
        "convert": _write_script(bin_dir / "convert", "from pathlib import Path\nimport sys\nassert len(sys.stdin.buffer.read()) > 100\nPath(sys.argv[-1][4:]).write_bytes(b'\\x89PNG\\r\\n\\x1a\\nfake-png')\n"),
    }


class SuiteTests(unittest.TestCase):
    def setUp(self):
        FakeDriver.instances.clear()

    def _dummy_binary(self, root):
        binary = root / "myhttp-desktop-prototype"
        binary.write_bytes(b"#!/bin/sh\nexit 0\n")
        binary.chmod(0o755)
        return binary

    def test_smoke_runs_three_scenarios_and_writes_screenshots(self):
        with tempfile.TemporaryDirectory() as directory:
            root, evidence = Path(directory), Path(directory) / "evidence"
            err = io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["smoke", str(self._dummy_binary(root)), str(evidence)], FakeDriver)
            self.assertEqual(code, 0, msg=err.getvalue())
            self.assertTrue(FakeDriver.instances[0].entered and FakeDriver.instances[0].closed)
            self.assertEqual(len(FakeDriver.instances[0].calls), 3)
            report = json.loads((evidence / "smoke-desktop.json").read_text(encoding="utf-8"))
            self.assertTrue(report["success"])
            self.assertEqual([s["stage"] for s in report["stages"]], list(sd.STAGES))
            for filename in sd.STAGE_SCREENSHOTS.values():
                self.assertEqual((evidence / filename).read_bytes()[:8], sd.PNG_SIGNATURE)

    def test_smoke_fails_if_corrupted_file_is_modified(self):
        def mutate(_idx, workspace_path, _sandbox, _shot):
            if workspace_path.name == "corrompido.json":
                workspace_path.write_bytes(b'{"version": 2}')

        with tempfile.TemporaryDirectory() as directory:
            root, evidence = Path(directory), Path(directory) / "evidence"
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                code = sd.main(["smoke", str(self._dummy_binary(root)), str(evidence)], lambda: FakeDriver(mutate))
            self.assertEqual(code, 1)
            self.assertTrue(FakeDriver.instances[0].closed)
            stages = {s["stage"]: s for s in json.loads((evidence / "smoke-desktop.json").read_text(encoding="utf-8"))["stages"]}
            self.assertEqual(stages["corrupted-file"]["result"], "failed")
            self.assertIn("arquivo corrompido foi alterado", stages["corrupted-file"]["details"]["error"])

            target = root / "c.json"
            sd.write_private_bytes(target, sd.CORRUPTED_BYTES)
            before = sd.snapshot_file(target, root)
            extra = root / "c.json.bak"
            extra.write_bytes(b"x")
            self.assertIn("extras", sd.verify_file_unchanged(target, root, before) or "")
            extra.unlink()
            target.chmod(0o644)
            self.assertIn("permissão", sd.verify_file_unchanged(target, root, before) or "")

    def test_smoke_redacts_token_and_skips_remaining_stages_on_error(self):
        def crash(*_):
            raise RuntimeError(f"falha {sd.SYNTHETIC_TOKEN}")

        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["smoke", str(self._dummy_binary(root)), str(evidence)], lambda: FakeDriver(crash))
            self.assertEqual(code, 1)
            self.assertTrue(FakeDriver.instances[0].closed)
            raw = (evidence / "smoke-desktop.json").read_text(encoding="utf-8")
            self.assertNotIn(sd.SYNTHETIC_TOKEN, err.getvalue() + raw)
            self.assertEqual([s["result"] for s in json.loads(raw)["stages"]], ["failed", "skipped", "skipped"])

    def test_keyboard_runs_both_scales_with_screenshots_and_checks_effects(self):
        original_min = sd.KEYBOARD_RESPONSE_MIN_S
        sd.KEYBOARD_RESPONSE_MIN_S = 0.0
        self.addCleanup(setattr, sd, "KEYBOARD_RESPONSE_MIN_S", original_min)
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["keyboard", str(self._dummy_binary(root)), str(evidence)], lambda: FakeKeyboardDriver())
            self.assertEqual(code, 0, msg=err.getvalue())
            driver = FakeDriver.instances[0]
            self.assertTrue(driver.entered and driver.closed)
            self.assertEqual(driver.required, 1)
            self.assertEqual([s.scale for s in driver.sessions], list(sd.KEYBOARD_SCALES))
            self.assertTrue(all(s.closed for s in driver.sessions))
            report = json.loads((evidence / "teclado-desktop.json").read_text(encoding="utf-8"))
            self.assertTrue(report["success"])
            new_url = report["new_url"]
            self.assertRegex(new_url, r"^http://127\.0\.0\.1:\d+/usuarios\?atalho=sknw$")
            self.assertEqual(report["shortcut_letters"], sd.KEYBOARD_SHORTCUT_LETTERS)
            self.assertEqual([s["scale"] for s in report["scales"]], list(sd.KEYBOARD_SCALES))
            for scale in sd.KEYBOARD_SCALES:
                scale_report = next(s for s in report["scales"] if s["scale"] == scale)
                self.assertEqual(scale_report["result"], "passed")
                self.assertEqual([s["stage"] for s in scale_report["stages"]], list(sd.KEYBOARD_STAGES))
                for stage in sd.KEYBOARD_STAGES:
                    shot = evidence / sd.keyboard_screenshot_name(scale, stage)
                    self.assertEqual(shot.read_bytes()[:8], sd.PNG_SIGNATURE)
                events = [event[1:] for event in driver.events if event[0] == scale]
                self.assertIn(("press", "ctrl+k"), events)
                self.assertIn(("type", sd.KEYBOARD_FILTER), events)
                self.assertIn(("type", sd.KEYBOARD_BODY_FILTER), events)
                self.assertIn(("press", "Return"), events)
                self.assertEqual(
                    events.count(("press", "Tab")),
                    sd.KEYBOARD_URL_TABS + sd.KEYBOARD_BODY_TAB_TABS
                    + sd.KEYBOARD_BODY_EDITOR_TABS + 1,
                )
                self.assertIn(("type", sd.KEYBOARD_BODY_PREFIX), events)
                self.assertIn(("type", sd.KEYBOARD_BODY_MARKER), events)
                self.assertIn(("press", "space"), events)
                self.assertIn(("press", "ctrl+a"), events)
                self.assertIn(("type", new_url), events)
                self.assertIn(("press", "ctrl+s"), events)
                self.assertIn(("press", "ctrl+Return"), events)
                stages = {s["stage"]: s for s in scale_report["stages"]}
                self.assertEqual(stages["requisicao"]["details"]["request"], "Requisição 2")
                self.assertTrue(stages["url-digitada"]["details"]["workspace_unchanged_before_save"])
                self.assertEqual(stages["url-digitada"]["details"]["url"], new_url)
                self.assertEqual(stages["url-digitada"]["details"]["url_tabs"], sd.KEYBOARD_URL_TABS)
                self.assertTrue(stages["salvo"]["details"]["workspace_contains_new_url"])
                self.assertTrue(stages["salvo"]["details"]["first_request_unchanged"])
                self.assertEqual(stages["salvo"]["details"]["saved_url"], new_url)
                self.assertEqual(stages["enviando"]["details"]["server_received_path"], sd.KEYBOARD_NEW_PATH_QUERY)
                self.assertEqual(stages["enviando"]["details"]["server_method"], "GET")
                self.assertTrue(stages["resposta"]["details"]["response_observed"])
                self.assertTrue(stages["resposta"]["details"]["success_bg_absent_before_send"])
                self.assertGreater(stages["resposta"]["details"]["success_bg_pixels"], 0)
                self.assertTrue(stages["corpo-salvo"]["details"]["body_saved"])
                self.assertTrue(stages["corpo-salvo"]["details"]["body_indented"])
                self.assertEqual(stages["corpo-salvo"]["details"]["saved_body"], sd.KEYBOARD_BODY_SAVED)
                self.assertEqual(stages["corpo-salvo"]["details"]["body_tab_tabs"], sd.KEYBOARD_BODY_TAB_TABS)
                self.assertEqual(stages["corpo-salvo"]["details"]["body_editor_tabs"], sd.KEYBOARD_BODY_EDITOR_TABS)
                self.assertEqual(stages["corpo-enviado"]["details"]["server_received_path"], sd.KEYBOARD_BODY_PATH)
                self.assertEqual(stages["corpo-enviado"]["details"]["server_method"], "POST")
                self.assertEqual(stages["corpo-enviado"]["details"]["server_body"], sd.KEYBOARD_BODY_SAVED)
                self.assertTrue(stages["corpo-enviado"]["details"]["server_body_matches_saved"])
                self.assertTrue(stages["corpo-enviado"]["details"]["body_has_no_extra_newline"])

    def test_keyboard_fails_when_response_screen_changes_to_error_instead_of_success(self):
        original_min = sd.KEYBOARD_RESPONSE_MIN_S
        sd.KEYBOARD_RESPONSE_MIN_S = 0.0
        self.addCleanup(setattr, sd, "KEYBOARD_RESPONSE_MIN_S", original_min)
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    ["keyboard", str(self._dummy_binary(root)), str(evidence)],
                    lambda: FakeKeyboardDriver(response_error=True),
                )
            self.assertEqual(code, 1)
            report = json.loads((evidence / "teclado-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertEqual([s["result"] for s in report["scales"]], ["failed", "skipped"])
            stages = {s["stage"]: s for s in report["scales"][0]["stages"]}
            self.assertEqual(stages["enviando"]["result"], "passed")
            self.assertIn("selo 200", stages["resposta"]["details"]["error"])
            self.assertIn("painel de erro", stages["resposta"]["details"]["error"])

    def test_keyboard_fails_if_typing_shortcut_letters_changes_workspace_before_save(self):
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    ["keyboard", str(self._dummy_binary(root)), str(evidence)],
                    lambda: FakeKeyboardDriver(mutate_on_type=True),
                )
            self.assertEqual(code, 1)
            report = json.loads((evidence / "teclado-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertEqual([s["result"] for s in report["scales"]], ["failed", "skipped"])
            stages = {s["stage"]: s for s in report["scales"][0]["stages"]}
            self.assertEqual(stages["url-digitada"]["result"], "failed")
            self.assertIn("atalho", stages["url-digitada"]["details"]["error"])
            self.assertEqual(stages["salvo"]["result"], "skipped")
            self.assertEqual([s["result"] for s in report["scales"][1]["stages"]], ["skipped"] * len(sd.KEYBOARD_STAGES))

    def test_keyboard_fails_when_save_does_not_write_new_url(self):
        original_save = sd.KEYBOARD_SAVE_TIMEOUT_S
        sd.KEYBOARD_SAVE_TIMEOUT_S = 0.05
        self.addCleanup(setattr, sd, "KEYBOARD_SAVE_TIMEOUT_S", original_save)
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    ["keyboard", str(self._dummy_binary(root)), str(evidence)],
                    lambda: FakeKeyboardDriver(save_workspace=False),
                )
            self.assertEqual(code, 1)
            report = json.loads((evidence / "teclado-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            stages = {s["stage"]: s for s in report["scales"][0]["stages"]}
            self.assertEqual(stages["salvo"]["result"], "failed")
            self.assertIn("URL nova", stages["salvo"]["details"]["error"])
            self.assertEqual(stages["enviando"]["result"], "skipped")

    def test_keyboard_reports_missing_xdotool_in_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    ["keyboard", str(self._dummy_binary(root)), str(evidence)],
                    lambda: FakeKeyboardDriver(missing_xdotool=True),
                )
            self.assertEqual(code, 1)
            self.assertIn("xdotool", err.getvalue())
            report = json.loads((evidence / "teclado-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertIn("xdotool", report["error"])
            self.assertEqual([s["result"] for s in report["scales"]], ["skipped", "skipped"])
            self.assertTrue(FakeDriver.instances[0].closed)

    def test_keyboard_workspace_filter_selects_only_second_request(self):
        doc = sd.make_keyboard_workspace("http://127.0.0.1:12345")
        requests = doc["collections"][0]["requests"]
        self.assertEqual(len(requests), 3)
        self.assertNotIn(sd.KEYBOARD_FILTER, requests[0]["name"].lower())
        self.assertNotIn(sd.KEYBOARD_FILTER, requests[0]["url"].lower())
        self.assertIn(sd.KEYBOARD_FILTER, requests[1]["url"].lower())
        self.assertEqual(requests[2]["method"], "POST")
        self.assertEqual(requests[2]["body_type"], "JSON")
        for field in ("name", "url"):
            self.assertIn(sd.KEYBOARD_BODY_FILTER, requests[2][field].lower())
            self.assertNotIn(sd.KEYBOARD_BODY_FILTER, requests[1][field].lower())
            self.assertNotIn(sd.KEYBOARD_FILTER, requests[2][field].lower())

    def test_keyboard_fails_when_save_changes_first_request(self):
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    ["keyboard", str(self._dummy_binary(root)), str(evidence)],
                    lambda: FakeKeyboardDriver(mutate_first_on_save=True),
                )
            self.assertEqual(code, 1)
            report = json.loads((evidence / "teclado-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            stages = {s["stage"]: s for s in report["scales"][0]["stages"]}
            self.assertEqual(stages["salvo"]["result"], "failed")
            self.assertIn("primeira requisição", stages["salvo"]["details"]["error"])
            self.assertEqual(stages["enviando"]["result"], "skipped")

    def test_keyboard_fails_when_local_server_does_not_receive_typed_path_and_query(self):
        original_timeout = sd.KEYBOARD_RESPONSE_TIMEOUT_S
        sd.KEYBOARD_RESPONSE_TIMEOUT_S = 0.05
        self.addCleanup(setattr, sd, "KEYBOARD_RESPONSE_TIMEOUT_S", original_timeout)
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    ["keyboard", str(self._dummy_binary(root)), str(evidence)],
                    lambda: FakeKeyboardDriver(send_http=False),
                )
            self.assertEqual(code, 1)
            report = json.loads((evidence / "teclado-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            stages = {s["stage"]: s for s in report["scales"][0]["stages"]}
            self.assertEqual(stages["enviando"]["result"], "failed")
            self.assertIn("servidor HTTP local", stages["enviando"]["details"]["error"])
            self.assertIn(sd.KEYBOARD_NEW_PATH_QUERY, stages["enviando"]["details"]["error"])
            self.assertEqual(stages["resposta"]["result"], "skipped")

    def test_import_mode_pastes_curl_saves_and_writes_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            driver = FakeImportDriver()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["import", str(self._dummy_binary(root)), str(evidence)], lambda: driver)
            self.assertEqual(code, 0, msg=err.getvalue())
            self.assertTrue(driver.entered and driver.closed)
            self.assertEqual(driver.required_keyboard, 1)
            self.assertEqual(driver.required_clipboard, 1)
            self.assertEqual(driver.clipboard, sd.IMPORT_COMMAND)
            self.assertTrue(driver.sessions and driver.sessions[0].closed)
            report = json.loads((evidence / "importar-desktop.json").read_text(encoding="utf-8"))
            self.assertTrue(report["success"])
            self.assertEqual([s["stage"] for s in report["stages"]], list(sd.IMPORT_STAGES))
            for stage in sd.IMPORT_STAGES:
                shot = evidence / f"importar-{stage}.png"
                self.assertEqual(shot.read_bytes()[:8], sd.PNG_SIGNATURE)
            stages = {s["stage"]: s for s in report["stages"]}
            self.assertEqual(stages["salvo"]["details"]["imported"], sd.IMPORT_EXPECTED)
            self.assertEqual(stages["salvo"]["details"]["request_count"], 4)
            self.assertEqual(stages["salvo"]["details"]["desktop_version"], 2)
            self.assertTrue(stages["salvo"]["details"]["original_requests_unchanged"])
            self.assertEqual(stages["salvo"]["details"]["new_requests"], 1)

    def test_import_mode_fails_if_original_request_changes(self):
        def damage(document):
            document["collections"][0]["requests"][0]["url"] = "http://127.0.0.1:9/quebrada"

        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            driver = FakeImportDriver(mutate_import_saved=damage)
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["import", str(self._dummy_binary(root)), str(evidence)], lambda: driver)
            self.assertEqual(code, 1)
            report = json.loads((evidence / "importar-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertIn("request-1", report["error"])
            stages = {s["stage"]: s for s in report["stages"]}
            self.assertEqual(stages["salvo"]["result"], "failed")

    def test_import_mode_fails_if_more_than_one_new_request_is_added(self):
        def add_extra(document):
            extra = json.loads(json.dumps(document["collections"][0]["requests"][0]))
            extra.update({"id": "extra-1", "url": "http://127.0.0.1:9/extra"})
            document["collections"][0]["requests"].append(extra)

        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            driver = FakeImportDriver(mutate_import_saved=add_extra)
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["import", str(self._dummy_binary(root)), str(evidence)], lambda: driver)
            self.assertEqual(code, 1)
            report = json.loads((evidence / "importar-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertIn("exatamente uma", report["error"])
            stages = {s["stage"]: s for s in report["stages"]}
            self.assertEqual(stages["salvo"]["result"], "failed")

    def test_import_mode_reports_missing_clipboard_tool(self):
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            driver = FakeImportDriver(missing_clipboard=True)
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["import", str(self._dummy_binary(root)), str(evidence)], lambda: driver)
            self.assertEqual(code, 1)
            self.assertTrue(driver.entered and driver.closed)
            report = json.loads((evidence / "importar-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertIn("xclip", report["error"])
            self.assertEqual([s["result"] for s in report["stages"]], ["skipped"] * len(sd.IMPORT_STAGES))

    def test_recover_mode_migrates_backs_up_and_reopens_restored_v1(self):
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            driver = FakeRecoverDriver()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["recover", str(self._dummy_binary(root)), str(evidence)], lambda: driver)
            self.assertEqual(code, 0, msg=err.getvalue())
            self.assertTrue(driver.entered and driver.closed)
            self.assertEqual(driver.required_keyboard, 1)
            self.assertTrue(driver.sessions and driver.sessions[0].closed)
            self.assertEqual(len(driver.calls), 1)
            report = json.loads((evidence / "recuperar-desktop.json").read_text(encoding="utf-8"))
            self.assertTrue(report["success"])
            self.assertEqual([s["stage"] for s in report["stages"]], list(sd.RECOVER_STAGES))
            stages = {s["stage"]: s for s in report["stages"]}
            self.assertTrue(stages["salvo-v2"]["details"]["backup_equals_original"])
            self.assertEqual(stages["salvo-v2"]["details"]["workspace_version_after"], 2)
            self.assertEqual(stages["salvo-v2"]["details"]["backup_mode"], "0600")
            self.assertTrue(stages["salvo-v2"]["details"]["v1_collection_preserved"])
            self.assertTrue(stages["salvo-v2"]["details"]["v1_request_preserved"])
            self.assertTrue(stages["salvo-v2"]["details"]["v1_environment_preserved"])
            self.assertEqual(stages["restaurado-v1"]["details"]["workspace_version"], 1)
            self.assertTrue(stages["restaurado-v1"]["details"]["workspace_equals_backup"])
            self.assertTrue(stages["restaurado-v1"]["details"]["workspace_rewritten"])
            self.assertTrue(stages["restaurado-v1"]["details"]["original_requests_preserved"])
            for stage in sd.RECOVER_STAGES:
                shot = evidence / (
                    "recuperar-restaurado-v1.png" if stage == "restaurado-v1"
                    else f"recuperar-{stage}.png"
                )
                self.assertEqual(shot.read_bytes()[:8], sd.PNG_SIGNATURE)

    def test_recover_mode_fails_when_backup_differs_from_original(self):
        original_timeout = sd.KEYBOARD_SAVE_TIMEOUT_S
        sd.KEYBOARD_SAVE_TIMEOUT_S = 0.05
        self.addCleanup(setattr, sd, "KEYBOARD_SAVE_TIMEOUT_S", original_timeout)
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            driver = FakeRecoverDriver(corrupt_backup=True)
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["recover", str(self._dummy_binary(root)), str(evidence)], lambda: driver)
            self.assertEqual(code, 1)
            self.assertTrue(driver.entered and driver.closed)
            report = json.loads((evidence / "recuperar-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertIn("backup .v1.bak", report["error"])
            stages = {s["stage"]: s for s in report["stages"]}
            self.assertEqual(stages["salvo-v2"]["result"], "failed")
            self.assertEqual(stages["restaurado-v1"]["result"], "skipped")

    def test_recover_mode_fails_when_v2_drops_v1_collection_request_or_environment(self):
        cases = (
            ("requisição", lambda doc: doc["collections"][0]["requests"].clear(), "legacy-request"),
            ("coleção", lambda doc: doc["collections"].clear(), "legacy-collection"),
            ("ambiente", lambda doc: doc["environments"].clear(), "legacy-env"),
        )
        for label, mutate, expected in cases:
            with self.subTest(label=label), tempfile.TemporaryDirectory() as directory:
                root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
                driver = FakeRecoverDriver(mutate_migrated=mutate)
                with redirect_stdout(io.StringIO()), redirect_stderr(err):
                    code = sd.main(["recover", str(self._dummy_binary(root)), str(evidence)], lambda: driver)
                self.assertEqual(code, 1)
                report = json.loads((evidence / "recuperar-desktop.json").read_text(encoding="utf-8"))
                self.assertFalse(report["success"])
                self.assertIn(expected, report["error"])
                stages = {s["stage"]: s for s in report["stages"]}
                self.assertEqual(stages["salvo-v2"]["result"], "failed")
                self.assertEqual(stages["restaurado-v1"]["result"], "skipped")

    def test_recover_mode_fails_when_restored_v1_copy_does_not_load(self):
        original_timeout = sd.KEYBOARD_SAVE_TIMEOUT_S
        sd.KEYBOARD_SAVE_TIMEOUT_S = 0.05
        self.addCleanup(setattr, sd, "KEYBOARD_SAVE_TIMEOUT_S", original_timeout)
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            driver = FakeRecoverDriver(block_restored_save=True)
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["recover", str(self._dummy_binary(root)), str(evidence)], lambda: driver)
            self.assertEqual(code, 1)
            self.assertTrue(driver.sessions and all(session.closed for session in driver.sessions))
            report = json.loads((evidence / "recuperar-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertIn("não regravou", report["error"])
            stages = {s["stage"]: s for s in report["stages"]}
            self.assertEqual(stages["salvo-v2"]["result"], "passed")
            self.assertEqual(stages["restaurado-v1"]["result"], "failed")

    def test_open_mode_opens_existing_workspace_without_changing_it(self):
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            workspace_dir = root / "ws"
            workspace_dir.mkdir()
            workspace = workspace_dir / "desktop.json"
            sd.write_private_json(workspace, sd.make_smoke_workspace())
            original = workspace.read_bytes()
            driver = FakeDriver()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    ["open", str(self._dummy_binary(root)), str(evidence), "--workspace", str(workspace)],
                    lambda: driver,
                )
            self.assertEqual(code, 0, msg=err.getvalue())
            self.assertTrue(driver.entered and driver.closed)
            self.assertEqual(workspace.read_bytes(), original)
            report = json.loads((evidence / "abertura-desktop.json").read_text(encoding="utf-8"))
            self.assertTrue(report["success"])
            self.assertEqual([s["stage"] for s in report["stages"]], list(sd.OPEN_STAGES))
            self.assertTrue(report["stages"][0]["details"]["workspace_unchanged"])
            self.assertTrue(report["stages"][0]["details"]["workspace_rewritten"])
            self.assertTrue(report["stages"][0]["details"]["original_requests_preserved"])
            self.assertTrue(driver.open_sessions and driver.open_sessions[0].closed)
            self.assertEqual((evidence / "abertura-janela.png").read_bytes()[:8], sd.PNG_SIGNATURE)

    def test_open_mode_fails_if_workspace_changes_during_open(self):
        def mutate(_idx, workspace_path, _sandbox, _shot):
            workspace_path.write_bytes(workspace_path.read_bytes() + b"\n")

        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            workspace_dir = root / "ws"
            workspace_dir.mkdir()
            workspace = workspace_dir / "desktop.json"
            sd.write_private_json(workspace, sd.make_smoke_workspace())
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    ["open", str(self._dummy_binary(root)), str(evidence), "--workspace", str(workspace)],
                    lambda: FakeDriver(mutate),
                )
            self.assertEqual(code, 1)
            report = json.loads((evidence / "abertura-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertIn("alterado", report["error"])
            self.assertEqual(report["stages"][0]["result"], "failed")

    def test_open_mode_fails_when_workspace_does_not_load_and_save_is_blocked(self):
        original_timeout = sd.KEYBOARD_SAVE_TIMEOUT_S
        sd.KEYBOARD_SAVE_TIMEOUT_S = 0.05
        self.addCleanup(setattr, sd, "KEYBOARD_SAVE_TIMEOUT_S", original_timeout)
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            workspace_dir = root / "ws"
            workspace_dir.mkdir()
            workspace = workspace_dir / "desktop.json"
            sd.write_private_bytes(workspace, sd.CORRUPTED_BYTES)
            original = workspace.read_bytes()
            driver = FakeDriver()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    ["open", str(self._dummy_binary(root)), str(evidence), "--workspace", str(workspace)],
                    lambda: driver,
                )
            self.assertEqual(code, 1)
            self.assertTrue(driver.entered and driver.closed)
            self.assertEqual(workspace.read_bytes(), original)
            self.assertTrue(driver.open_sessions and driver.open_sessions[0].closed)
            report = json.loads((evidence / "abertura-desktop.json").read_text(encoding="utf-8"))
            self.assertFalse(report["success"])
            self.assertIn("não regravou", report["error"])
            self.assertEqual(report["stages"][0]["result"], "failed")

    def test_resolve_display_tools_does_not_require_xdotool(self):
        def which(command):
            return None if command == "xdotool" else f"/usr/bin/{command}"

        resolved = sd.resolve_display_tools(which)
        self.assertNotIn("xdotool", resolved)
        self.assertFalse(hasattr(sd, "resolve_keyboard_tools"))

    def test_wait_for_response_fails_on_deadline_when_screen_keeps_changing(self):
        class ChangingSession:
            calls = 0

            def check_alive(self, _phase):
                pass

            def capture_xwd(self):
                self.calls += 1
                return _fake_xwd(0x30 + self.calls % 2), ""

        session = ChangingSession()
        with self.assertRaisesRegex(RuntimeError, "Tempo limite"):
            sd.wait_for_response(session, _fake_xwd(0x30), timeout_s=0.05)
        self.assertGreaterEqual(session.calls, 2)

    def test_wait_for_response_fails_when_screen_is_equal(self):
        class EqualSession:
            def check_alive(self, _phase):
                pass

            def capture_xwd(self):
                return _fake_xwd(0x30), ""

        with self.assertRaisesRegex(RuntimeError, r"diferença observada: 0"):
            sd.wait_for_response(EqualSession(), _fake_xwd(0x30), timeout_s=0.05)

    def test_benchmark_writes_json_and_markdown_for_default_sizes(self):
        with tempfile.TemporaryDirectory() as directory:
            root, evidence, err = Path(directory), Path(directory) / "evidence", io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(["benchmark", str(self._dummy_binary(root)), str(evidence)], FakeDriver)
            self.assertEqual(code, 0, msg=err.getvalue())
            driver = FakeDriver.instances[0]
            self.assertTrue(driver.closed)
            self.assertEqual(len(driver.calls), len(sd.DEFAULT_SIZES) * sd.DEFAULT_RUNS)
            self.assertTrue(all(c["screenshot_path"] is None for c in driver.calls))
            report = json.loads((evidence / "benchmark-desktop.json").read_text(encoding="utf-8"))
            self.assertEqual(report["parameters"]["sizes_requests"], list(sd.DEFAULT_SIZES))
            markdown = (evidence / "benchmark-desktop.md").read_text(encoding="utf-8")
            for size in sd.DEFAULT_SIZES:
                self.assertIn(f"| {size} |", markdown)


class XvfbDriverTests(unittest.TestCase):
    def test_xvfb_roda_com_noreset_para_nao_reiniciar_entre_clientes(self):
        with tempfile.TemporaryDirectory() as directory:
            root, args_file = Path(directory), Path(directory) / "xvfb-args.json"
            xwd_body = (
                "import struct, sys\n"
                "fields = [0] * 25; fields[0], fields[1], fields[11] = 100, 7, 32\n"
                "words = [0x12141CFF, 0x9B98F8FF] * 16\n"
                "sys.stdout.buffer.write(struct.pack('>25I', *fields) + b''.join(struct.pack('>I', w) for w in words))\n"
            )
            tools = _make_fake_toolchain(root, xwd_body)
            tools["xvfb"] = _write_script(
                root / "fake-bin" / "Xvfb",
                "import json, os, sys, time\n"
                f"open({str(args_file)!r}, 'w', encoding='utf-8').write(json.dumps(sys.argv[1:]))\n"
                "fd = int(sys.argv[sys.argv.index('-displayfd') + 1])\n"
                "os.write(fd, b'77\\n'); os.close(fd); time.sleep(30)\n",
            )
            with sd.XvfbDriver(tools=tools) as driver:
                xvfb_pid = driver._process.pid
            self.assertIn("-noreset", json.loads(args_file.read_text(encoding="utf-8")))
            with self.assertRaises(ProcessLookupError):
                os.kill(xvfb_pid, 0)

    def _make_app(self, root, marker, pid_file):
        return Path(_write_script(
            root / "fake-app",
            "from pathlib import Path\nimport os, time\n"
            "assert os.environ.get('DISPLAY') == ':77' and 'WAYLAND_DISPLAY' not in os.environ\n"
            f"Path({str(pid_file)!r}).write_text(str(os.getpid()), encoding='utf-8')\n"
            f"Path({str(marker)!r}).write_text('ok', encoding='utf-8')\ntime.sleep(30)\n",
        ))

    def test_open_window_waits_for_first_visible_frame_in_smoke_and_benchmark(self):
        with tempfile.TemporaryDirectory() as directory:
            root, counter, marker = Path(directory), Path(directory) / "xwd-count", Path(directory) / "window-mapped"
            xwd_body = (
                "from pathlib import Path\nimport struct, sys, time\n"
                f"p = Path({str(counter)!r}); n = int(p.read_text()) + 1 if p.exists() else 1; p.write_text(str(n))\n"
                "fields = [0] * 25; fields[0], fields[1], fields[11] = 100, 7, 32\n"
                "words = [0] * 32 if n < 3 else ([0x12141CFF, 0x9B98F8FF] * 16)\n"
                "if n < 3: time.sleep(0.03)\n"
                "sys.stdout.buffer.write(struct.pack('>25I', *fields) + b''.join(struct.pack('>I', w) for w in words))\n"
            )
            tools, pid_file, ws = _make_fake_toolchain(root, xwd_body), root / "app.pid", root / "desktop.json"
            app = self._make_app(root, marker, pid_file)
            sd.write_private_json(ws, sd.make_smoke_workspace())
            with sd.XvfbDriver(tools=tools) as driver:
                xvfb_pid = driver._process.pid
                for idx, shot in enumerate((root / "janela.png", None)):
                    counter.unlink(missing_ok=True)
                    marker.unlink(missing_ok=True)
                    measured = driver.open_window(app, ws, root / f"sb-{idx}", screenshot_path=shot, timeout_s=5.0)
                    self.assertGreaterEqual(int(counter.read_text()), 3)
                    self.assertGreaterEqual(measured.startup_ms, 50.0)
                    self.assertGreater(measured.rss_kib, 0)
                    self.assertGreaterEqual(measured.peak_rss_kib, measured.rss_kib)
                    if shot is not None:
                        self.assertEqual(shot.read_bytes()[:8], sd.PNG_SIGNATURE)
                    with self.assertRaises(ProcessLookupError):
                        os.kill(int(pid_file.read_text(encoding="utf-8")), 0)
            with self.assertRaises(ProcessLookupError):
                os.kill(xvfb_pid, 0)

    def test_open_window_uses_scale_and_keyboard_xdotool_isolated_display(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            info = root / "app-info.txt"
            xdo_log = root / "xdotool.log"
            xwd_body = (
                "import struct, sys\n"
                "fields = [0] * 25; fields[0], fields[1], fields[11] = 100, 7, 32\n"
                "words = [0x12141CFF, 0x9B98F8FF] * 16\n"
                "sys.stdout.buffer.write(struct.pack('>25I', *fields) + b''.join(struct.pack('>I', w) for w in words))\n"
            )
            tools = _make_fake_toolchain(root, xwd_body)
            tools["xdotool"] = _write_script(
                root / "fake-bin" / "xdotool",
                "import os, sys\n"
                "assert os.environ.get('DISPLAY') == ':77'\n"
                f"open({str(xdo_log)!r}, 'a', encoding='utf-8').write(' '.join(sys.argv[1:]) + '\\n')\n",
            )
            app = Path(_write_script(
                root / "fake-scale-app",
                "from pathlib import Path\nimport os, time\n"
                f"Path({str(info)!r}).write_text('\\n'.join([\n"
                "    os.environ.get('GPUI_X11_SCALE_FACTOR', ''),\n"
                "    os.environ.get('HOME', ''),\n"
                "    os.environ.get('XDG_DATA_HOME', ''),\n"
                "    os.environ.get('DISPLAY', ''),\n"
                "    str('WAYLAND_DISPLAY' in os.environ),\n"
                "]), encoding='utf-8')\n"
                f"Path({str(root / 'window-mapped')!r}).write_text('ok', encoding='utf-8')\n"
                "time.sleep(30)\n",
            ))
            ws = root / "desktop.json"
            sd.write_private_json(ws, sd.make_smoke_workspace())
            with sd.XvfbDriver(tools=tools) as driver:
                self.assertEqual(driver.require_keyboard(), tools["xdotool"])
                driver._run_xdotool(["key", "Return"])
                driver.open_window(app, ws, root / "sb", timeout_s=5.0, scale=2)
            self.assertEqual(xdo_log.read_text(encoding="utf-8").strip(), "key Return")
            lines = info.read_text(encoding="utf-8").splitlines()
            self.assertEqual(lines, ["2", str(root / "sb" / "home"), str(root / "sb" / "xdg-data"), ":77", "False"])

            missing_tools = dict(tools)
            missing_tools.pop("xdotool")
            driver = sd.XvfbDriver(tools=missing_tools)
            original_which = sd.shutil.which
            try:
                sd.shutil.which = lambda command: None if command == "xdotool" else f"/usr/bin/{command}"
                with self.assertRaisesRegex(RuntimeError, "modo teclado: xdotool"):
                    driver.require_keyboard()
            finally:
                sd.shutil.which = original_which

    def test_set_clipboard_uses_isolated_display_and_passes_text(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            record = root / "xclip.txt"
            xwd_body = (
                "import struct, sys\n"
                "fields = [0] * 25; fields[0], fields[1], fields[11] = 100, 7, 32\n"
                "words = [0x12141CFF, 0x9B98F8FF] * 16\n"
                "sys.stdout.buffer.write(struct.pack('>25I', *fields) + b''.join(struct.pack('>I', w) for w in words))\n"
            )
            tools = _make_fake_toolchain(root, xwd_body)
            tools["xclip"] = _write_script(
                root / "fake-bin" / "xclip",
                "from pathlib import Path\nimport os, sys\n"
                "record = Path(" + repr(str(record)) + ")\n"
                "record.write_text(os.environ.get('DISPLAY', '') + '\\n' + ' '.join(sys.argv[1:]) + '\\n' + sys.stdin.read(), encoding='utf-8')\n",
            )
            with sd.XvfbDriver(tools=tools) as driver:
                xvfb_pid = driver._process.pid
                driver.set_clipboard(sd.IMPORT_COMMAND)
            lines = record.read_text(encoding="utf-8").splitlines()
            self.assertEqual(lines[0], ":77")
            self.assertEqual(lines[1], "-selection clipboard -quiet -loops 1")
            self.assertEqual(lines[2], sd.IMPORT_COMMAND)
            with self.assertRaises(ProcessLookupError):
                os.kill(xvfb_pid, 0)

    def test_open_window_fails_when_window_stays_blank_until_timeout(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            xwd_body = (
                "import struct, sys\nfields = [0] * 25; fields[0], fields[1], fields[11] = 100, 7, 32\n"
                "sys.stdout.buffer.write(struct.pack('>25I', *fields) + b'\\x00' * 128)\n"
            )
            tools, pid_file = _make_fake_toolchain(root, xwd_body), root / "app.pid"
            app = self._make_app(root, root / "window-mapped", pid_file)
            ws, shot, diag = root / "desktop.json", root / "janela.png", root / "falha-janela.png"
            sd.write_private_json(ws, sd.make_smoke_workspace())
            with sd.XvfbDriver(tools=tools) as driver:
                xvfb_pid = driver._process.pid
                with self.assertRaisesRegex(RuntimeError, "conteúdo visível"):
                    driver.open_window(app, ws, root / "sb", screenshot_path=shot, diagnostic_screenshot_path=diag, timeout_s=0.25)
                self.assertFalse(shot.exists())
                self.assertEqual(diag.read_bytes()[:8], sd.PNG_SIGNATURE)
                with self.assertRaises(ProcessLookupError):
                    os.kill(int(pid_file.read_text(encoding="utf-8")), 0)
            with self.assertRaises(ProcessLookupError):
                os.kill(xvfb_pid, 0)

    def test_early_exit_redacts_token_and_terminate_escalates_to_sigkill(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tools = _make_fake_toolchain(root, "import sys; sys.exit(1)\n")
            crashing = Path(_write_script(root / "crash", f"import sys; sys.stderr.write('erro {sd.SYNTHETIC_TOKEN}\\n'); sys.exit(3)\n"))
            ws = root / "desktop.json"
            sd.write_private_json(ws, sd.make_smoke_workspace())
            with sd.XvfbDriver(tools=tools) as driver:
                xvfb_pid = driver._process.pid
                with self.assertRaises(RuntimeError) as ctx:
                    driver.open_window(crashing, ws, root / "sb", timeout_s=5.0)
                self.assertIn("código 3", str(ctx.exception))
                self.assertNotIn(sd.SYNTHETIC_TOKEN, str(ctx.exception))
            with self.assertRaises(ProcessLookupError):
                os.kill(xvfb_pid, 0)

        proc = subprocess.Popen(
            [sys.executable, "-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); print('ok', flush=True); time.sleep(30)"],
            stdout=subprocess.PIPE, text=True, start_new_session=True,
        )
        try:
            self.assertEqual(proc.stdout.readline().strip(), "ok")
            sd.terminate_process(proc, label="teimoso", timeout_s=0.15)
            self.assertIsNotNone(proc.poll())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
