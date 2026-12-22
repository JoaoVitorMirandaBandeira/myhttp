from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from tools import smoke_desktop as sd


class FakeDriver:
    instances = []

    def __init__(self, behavior=None):
        self.behavior, self.entered, self.closed, self.calls = behavior, False, False, []
        FakeDriver.instances.append(self)

    def __enter__(self):
        self.entered = True
        return self

    def __exit__(self, *_exc):
        self.closed = True
        return False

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
