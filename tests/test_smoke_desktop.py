from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import stat
import struct
import subprocess
import sys
import tempfile
import time
import unittest

from tools import benchmark as engine_benchmark
from tools import smoke_desktop as sd


def make_fake_xwd(pixel_words):
    header_fields = [0] * 25
    header_fields[0] = 100  # header_size
    header_fields[1] = 7  # file_version (XWD v7)
    header_fields[11] = 32  # bits_per_pixel
    header_fields[19] = 0  # ncolors
    header = struct.pack(">25I", *header_fields)
    body = b"".join(struct.pack(">I", word) for word in pixel_words)
    return header + body


class FakeDriver:
    """Driver substituto sem servidor gráfico para testar a orquestração."""

    instances = []

    def __init__(self, behavior=None):
        self.behavior = behavior
        self.entered = False
        self.closed = False
        self.calls = []
        FakeDriver.instances.append(self)

    def __enter__(self):
        self.entered = True
        return self

    def __exit__(self, exc_type, exc, tb):
        self.closed = True
        return False

    def open_window(
        self,
        binary,
        workspace_path,
        sandbox_dir,
        expected_title=sd.EXPECTED_TITLE,
        screenshot_path=None,
        diagnostic_screenshot_path=None,
        timeout_s=sd.DEFAULT_TIMEOUT_S,
    ):
        call_index = len(self.calls)
        self.calls.append(
            {
                "binary": binary,
                "workspace_path": workspace_path,
                "sandbox_dir": sandbox_dir,
                "expected_title": expected_title,
                "screenshot_path": screenshot_path,
                "timeout_s": timeout_s,
            }
        )
        if self.behavior is not None:
            result = self.behavior(
                call_index,
                workspace_path,
                sandbox_dir,
                screenshot_path,
                diagnostic_screenshot_path,
            )
            if result is not None:
                return result

        screenshot_bytes = None
        if screenshot_path is not None:
            screenshot_path.parent.mkdir(parents=True, exist_ok=True)
            payload = sd.PNG_SIGNATURE + b"fake-png-content"
            screenshot_path.write_bytes(payload)
            screenshot_bytes = len(payload)

        return sd.WindowMeasurement(
            window_id="0x200003",
            title=expected_title,
            startup_ms=1200.0 + call_index * 25.0,
            rss_kib=230_000 + call_index * 512,
            peak_rss_kib=235_000 + call_index * 512,
            process_alive=True,
            screenshot_bytes=screenshot_bytes,
        )


class WorkspaceAndSnapshotTests(unittest.TestCase):
    def test_smoke_and_benchmark_workspaces_match_v2_schema(self):
        smoke_doc = sd.make_smoke_workspace()
        self.assertEqual(smoke_doc["version"], 2)
        self.assertEqual(smoke_doc["active_environment"], "smoke-env")
        self.assertEqual(
            smoke_doc["environments"][0]["variables"]["token"],
            sd.SYNTHETIC_TOKEN,
        )
        self.assertEqual(
            sd.redact(f"falha com {sd.SYNTHETIC_TOKEN} no stderr"),
            "falha com [redigido] no stderr",
        )

        self.assertEqual(sd.DEFAULT_SIZES, engine_benchmark.DEFAULT_SIZES)
        for size in (1, 100):
            self.assertEqual(
                sd.make_workspace(size),
                engine_benchmark.make_workspace(size),
            )

    def test_snapshot_detects_any_mutation_or_extra_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            target = root / "corrompido.json"
            sd.write_private_bytes(target, sd.CORRUPTED_BYTES)
            self.assertEqual(stat.S_IMODE(target.stat().st_mode), 0o600)

            before = sd.snapshot_file(target, root)
            (root / "home").mkdir()
            (root / "xdg-data").mkdir()
            (root / "logs").mkdir()
            self.assertIsNone(sd.verify_file_unchanged(target, root, before))

            # Alteração de permissão.
            target.chmod(0o644)
            self.assertIn(
                "permissão",
                sd.verify_file_unchanged(target, root, before) or "",
            )
            target.chmod(0o600)

            # Arquivo extra (como backup ou lock).
            extra = root / "corrompido.json.v1.bak"
            extra.write_bytes(b"backup")
            self.assertIn(
                "arquivos extras",
                sd.verify_file_unchanged(target, root, before) or "",
            )
            extra.unlink()

            # Alteração do conteúdo.
            target.write_bytes(b"{}")
            self.assertIn(
                "conteúdo",
                sd.verify_file_unchanged(target, root, before) or "",
            )

            # Substituição por outro inode com os mesmos bytes originais.
            replacement = root / "novo.tmp"
            sd.write_private_bytes(replacement, sd.CORRUPTED_BYTES)
            replacement.replace(target)
            self.assertIn(
                "inode",
                sd.verify_file_unchanged(target, root, before) or "",
            )

            # Remoção do arquivo.
            target.unlink()
            self.assertIn(
                "removido",
                sd.verify_file_unchanged(target, root, before) or "",
            )


class EnvironmentAndParserTests(unittest.TestCase):
    def test_isolated_env_forces_x11_and_private_paths(self):
        base = {
            "PATH": "/usr/bin",
            "WAYLAND_DISPLAY": "wayland-0",
            "XAUTHORITY": "/home/real/.Xauthority",
            "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/dbus-test",
        }
        env = sd.build_isolated_env(
            ":42", Path("/tmp/fake-home"), Path("/tmp/fake-xdg"), base_env=base
        )
        self.assertNotIn("WAYLAND_DISPLAY", env)
        self.assertNotIn("XAUTHORITY", env)
        self.assertEqual(env["DISPLAY"], ":42")
        self.assertEqual(env["HOME"], "/tmp/fake-home")
        self.assertEqual(env["XDG_DATA_HOME"], "/tmp/fake-xdg")
        self.assertEqual(env["GPUI_X11_SCALE_FACTOR"], "1")
        self.assertEqual(
            env["DBUS_SESSION_BUS_ADDRESS"], "unix:path=/tmp/dbus-test"
        )

    def test_reads_package_version_without_running_binary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            manifest = root / "prototypes" / "desktop" / "Cargo.toml"
            manifest.parent.mkdir(parents=True)
            manifest.write_text(
                '[package]\nname = "myhttp-desktop-prototype"\nversion = "0.1.0"\n',
                encoding="utf-8",
            )
            binary = (
                root
                / "prototypes"
                / "desktop"
                / "target"
                / "release"
                / "myhttp-desktop-prototype"
            )
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"#!/bin/false\n")
            self.assertEqual(
                sd.read_desktop_package(binary),
                "myhttp-desktop-prototype 0.1.0",
            )

    def test_parses_proc_status_rss_and_hwm(self):
        status_text = (
            "Name:\tmyhttp-desktop\n"
            "VmPeak:\t 1200000 kB\n"
            "VmHWM:\t  245120 kB\n"
            "VmRSS:\t  238080 kB\n"
        )
        self.assertEqual(
            sd.parse_proc_status_rss_kib(status_text),
            (238080, 245120),
        )
        with self.assertRaisesRegex(RuntimeError, "VmRSS ausente"):
            sd.parse_proc_status_rss_kib("Name:\tsem-memoria\n")

        with tempfile.TemporaryDirectory() as directory:
            proc_root = Path(directory)
            (proc_root / "999").mkdir()
            (proc_root / "999" / "status").write_text(
                "VmRSS:\t  123456 kB\n", encoding="utf-8"
            )
            self.assertEqual(
                sd.read_process_rss_kib(999, proc_root=proc_root),
                (123456, 123456),
            )
            with self.assertRaisesRegex(RuntimeError, "Não foi possível ler RSS"):
                sd.read_process_rss_kib(888, proc_root=proc_root)

    def test_parses_xwininfo_and_xprop_outputs(self):
        tree_output = """
xwininfo: Window id: 0x3a6 (the root window) (has no name)

  Root window id: 0x3a6 (the root window) (has no name)
  Parent window id: 0x0 (none)
     2 children:
     0x200001 (has no name): ()  1x1+0+0  +0+0
     0x200003 "myhttp": ("io.github.myhttp.Prototype" "myhttp")  1440x900+80+50  +80+50
"""
        self.assertEqual(
            sd.parse_xwininfo_tree(tree_output),
            [("0x200001", None), ("0x200003", "myhttp")],
        )

        window_output = """
xwininfo: Window id: 0x200003 "myhttp"

  Absolute upper-left X:  80
  Absolute upper-left Y:  50
  Width: 1440
  Height: 900
  Depth: 24
  Map State: IsViewable
"""
        self.assertEqual(
            sd.parse_xwininfo_window(window_output),
            {
                "map_state": "IsViewable",
                "width": 1440,
                "height": 900,
                "title": "myhttp",
            },
        )

        xprop_utf8 = (
            '_NET_WM_NAME(UTF8_STRING) = "myhttp — Requisição \\"1\\""\n'
            'WM_NAME(STRING) = "legado"\n'
            "_NET_WM_PID(CARDINAL) = 4321\n"
        )
        self.assertEqual(
            sd.parse_xprop_window(xprop_utf8),
            {"title": 'myhttp — Requisição "1"', "pid": 4321},
        )

        xprop_fallback = (
            "_NET_WM_NAME:  not found.\n"
            'WM_NAME(STRING) = "myhttp"\n'
            "_NET_WM_PID:  no such atom on any window.\n"
        )
        self.assertEqual(
            sd.parse_xprop_window(xprop_fallback),
            {"title": "myhttp", "pid": None},
        )

    def test_xwd_content_detection_and_display_tool_validation(self):
        self.assertFalse(sd.xwd_has_visible_content(b"curto"))
        self.assertFalse(
            sd.xwd_has_visible_content(make_fake_xwd([0] * 32))
        )
        self.assertTrue(
            sd.xwd_has_visible_content(
                make_fake_xwd([0x12141CFF, 0x9B98F8FF] * 16)
            )
        )

        with self.assertRaisesRegex(RuntimeError, "Xvfb"):
            sd.resolve_display_tools(which=lambda _: None)

        available = {
            "Xvfb": "/usr/bin/Xvfb",
            "xwininfo": "/usr/bin/xwininfo",
            "xprop": "/usr/bin/xprop",
            "import": "/usr/bin/import",
        }
        resolved = sd.resolve_display_tools(which=available.get)
        self.assertEqual(resolved["xvfb"], "/usr/bin/Xvfb")
        self.assertEqual(resolved["import"], "/usr/bin/import")


class MetricsAndProcessCleanupTests(unittest.TestCase):
    def test_percentiles_and_markdown_report(self):
        timing = sd.summarize_times([1500.0, 1200.0, 1800.0])
        self.assertEqual(timing["p50_ms"], 1500.0)
        self.assertAlmostEqual(timing["p95_ms"], 1770.0)

        rss = sd.summarize_rss([230_400, 232_448, 231_424], [240_640])
        self.assertEqual(rss["p50_kib"], 231_424.0)
        self.assertEqual(rss["peak"], 240_640)

        report = {
            "environment": {
                "cpu": "CPU Sintética",
                "cpu_cores": 4,
                "memory_total_mib": 16384.0,
                "distro": "Ubuntu 24.04 LTS",
                "kernel": "6.8.0",
                "package": "myhttp-desktop-prototype 0.1.0",
                "binary_bytes": 98 * 1024 * 1024,
                "rustc": "rustc 1.85.0",
                "display_server": "Xvfb (1600x1000x24)",
            },
            "parameters": {
                "sizes_requests": [100, 1000, 10000],
                "runs": 3,
            },
            "results": [
                {
                    "requests": size,
                    "workspace_bytes": size * 400,
                    "runs": 3,
                    "startup_ms": {
                        "samples": [1000.0, 1100.0, 1200.0],
                        "p50_ms": 1100.0,
                        "p95_ms": 1190.0,
                    },
                    "rss_kib": {
                        "samples": [235_520, 235_520, 235_520],
                        "peak_samples": [239_616, 239_616, 239_616],
                        "p50_kib": 235_520.0,
                        "p95_kib": 235_520.0,
                        "peak": 239_616,
                    },
                }
                for size in sd.DEFAULT_SIZES
            ],
        }
        markdown = sd.format_markdown(report)
        self.assertIn("CPU Sintética (4 núcleos lógicos)", markdown)
        self.assertIn("Ubuntu 24.04 LTS", markdown)
        self.assertIn("myhttp-desktop-prototype 0.1.0 (98.00 MiB)", markdown)
        self.assertIn("| 100 | 1100.00 | 1190.00 | 230.00 | 230.00 | 234.00 |", markdown)
        self.assertIn("| 1000 |", markdown)
        self.assertIn("| 10000 |", markdown)

    def test_terminate_process_escalates_to_sigkill_when_sigterm_is_ignored(self):
        script = (
            "import signal, sys, time\n"
            "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            "sys.stdout.write('ready\\n')\n"
            "sys.stdout.flush()\n"
            "time.sleep(30)\n"
        )
        process = subprocess.Popen(
            [sys.executable, "-c", script],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        try:
            self.assertEqual(process.stdout.readline().strip(), "ready")
            sd.terminate_process(process, label="processo-teimoso", timeout_s=0.2)
            self.assertIsNotNone(process.poll())
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)


class SuiteOrchestrationTests(unittest.TestCase):
    def setUp(self):
        FakeDriver.instances.clear()

    def _create_dummy_binary(self, directory, executable=True):
        binary = Path(directory) / "myhttp-desktop-prototype"
        binary.write_bytes(b"#!/bin/sh\nexit 0\n")
        binary.chmod(0o755 if executable else 0o644)
        return binary

    def test_full_suite_writes_smoke_screenshots_and_three_size_benchmarks(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = self._create_dummy_binary(root)
            evidence = root / "evidence"

            out = io.StringIO()
            err = io.StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                code = sd.main(
                    [str(binary), str(evidence), "--runs", "2"],
                    driver_factory=FakeDriver,
                )

            self.assertEqual(code, 0, msg=err.getvalue())
            self.assertEqual(len(FakeDriver.instances), 1)
            driver = FakeDriver.instances[0]
            self.assertTrue(driver.entered)
            self.assertTrue(driver.closed)
            # 3 cenários de smoke + (3 tamanhos * 2 execuções) = 9 aberturas.
            self.assertEqual(len(driver.calls), 3 + 3 * 2)

            smoke_report = json.loads(
                (evidence / "smoke-desktop.json").read_text(encoding="utf-8")
            )
            self.assertTrue(smoke_report["success"])
            self.assertEqual(
                [stage["stage"] for stage in smoke_report["stages"]],
                list(sd.STAGES),
            )
            self.assertTrue(
                all(
                    stage["result"] == "passed"
                    for stage in smoke_report["stages"]
                )
            )
            for filename in sd.STAGE_SCREENSHOTS.values():
                shot = evidence / filename
                self.assertTrue(shot.is_file(), filename)
                self.assertEqual(shot.read_bytes()[:8], sd.PNG_SIGNATURE)

            bench_report = json.loads(
                (evidence / "benchmark-desktop.json").read_text(encoding="utf-8")
            )
            self.assertEqual(
                bench_report["parameters"]["sizes_requests"],
                list(sd.DEFAULT_SIZES),
            )
            self.assertEqual(len(bench_report["results"]), 3)
            for item in bench_report["results"]:
                self.assertIn("p50_ms", item["startup_ms"])
                self.assertIn("p95_ms", item["startup_ms"])
                self.assertIn("p50_kib", item["rss_kib"])
                self.assertIn("p95_kib", item["rss_kib"])
                self.assertIn("peak", item["rss_kib"])

            markdown = (evidence / "benchmark-desktop.md").read_text(
                encoding="utf-8"
            )
            self.assertIn("# Referência de desempenho da janela Rust", markdown)
            for size in sd.DEFAULT_SIZES:
                self.assertIn(f"| {size} |", markdown)

    def test_fails_and_cleans_up_if_corrupted_file_is_modified(self):
        def mutate_corrupted(
            call_index, workspace_path, _sandbox, _shot, _diag
        ):
            if workspace_path.name == "corrompido.json":
                workspace_path.write_bytes(b'{"version": 2}')
            return None

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = self._create_dummy_binary(root)
            evidence = root / "evidence"

            err = io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    [str(binary), str(evidence)],
                    driver_factory=lambda: FakeDriver(behavior=mutate_corrupted),
                )

            self.assertEqual(code, 1)
            self.assertTrue(FakeDriver.instances[0].closed)
            self.assertIn("corrupted-file", err.getvalue())
            smoke_report = json.loads(
                (evidence / "smoke-desktop.json").read_text(encoding="utf-8")
            )
            self.assertFalse(smoke_report["success"])
            stages = {item["stage"]: item for item in smoke_report["stages"]}
            self.assertEqual(stages["workspace-v2"]["result"], "passed")
            self.assertEqual(stages["missing-file"]["result"], "passed")
            self.assertEqual(stages["corrupted-file"]["result"], "failed")
            self.assertIn(
                "arquivo corrompido foi alterado",
                stages["corrupted-file"]["details"]["error"],
            )
            self.assertFalse((evidence / "benchmark-desktop.json").exists())

    def test_redacts_synthetic_token_and_marks_remaining_stages_skipped_on_crash(self):
        def crash_first(*_args):
            raise RuntimeError(
                f"janela falhou com segredo {sd.SYNTHETIC_TOKEN}"
            )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = self._create_dummy_binary(root)
            evidence = root / "evidence"

            err = io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    [str(binary), str(evidence)],
                    driver_factory=lambda: FakeDriver(behavior=crash_first),
                )

            self.assertEqual(code, 1)
            self.assertTrue(FakeDriver.instances[0].closed)
            self.assertNotIn(sd.SYNTHETIC_TOKEN, err.getvalue())
            raw_evidence = (evidence / "smoke-desktop.json").read_text(
                encoding="utf-8"
            )
            self.assertNotIn(sd.SYNTHETIC_TOKEN, raw_evidence)
            smoke_report = json.loads(raw_evidence)
            self.assertFalse(smoke_report["success"])
            results = [item["result"] for item in smoke_report["stages"]]
            self.assertEqual(results, ["failed", "skipped", "skipped"])

    def test_missing_binary_writes_failed_evidence_without_starting_driver(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            missing_binary = root / "inexistente"
            evidence = root / "evidence"

            err = io.StringIO()
            with redirect_stdout(io.StringIO()), redirect_stderr(err):
                code = sd.main(
                    [str(missing_binary), str(evidence)],
                    driver_factory=FakeDriver,
                )

            self.assertEqual(code, 1)
            self.assertEqual(len(FakeDriver.instances), 0)
            self.assertIn("Binário da janela não encontrado", err.getvalue())
            smoke_report = json.loads(
                (evidence / "smoke-desktop.json").read_text(encoding="utf-8")
            )
            self.assertFalse(smoke_report["success"])
            self.assertIn("não encontrado", smoke_report["error"])


class XvfbDriverMockedSubprocessTests(unittest.TestCase):
    """Exercita XvfbDriver com scripts falsos sem abrir servidor gráfico."""

    def _write_script(self, path, body):
        path.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
        path.chmod(0o755)
        return str(path)

    def _make_fake_toolchain(self, root):
        bin_dir = root / "fake-bin"
        bin_dir.mkdir()
        xvfb = self._write_script(
            bin_dir / "Xvfb",
            (
                "import os, sys, time\n"
                "idx = sys.argv.index('-displayfd')\n"
                "fd = int(sys.argv[idx + 1])\n"
                "os.write(fd, b'77\\n')\n"
                "os.close(fd)\n"
                "time.sleep(30)\n"
            ),
        )
        marker = root / "window-mapped"
        xwininfo = self._write_script(
            bin_dir / "xwininfo",
            (
                "from pathlib import Path\n"
                "import sys\n"
                "if '-tree' in sys.argv:\n"
                "    print('  Root window id: 0x3a6 (the root window) (has no name)')\n"
                f"    if Path({str(marker)!r}).exists():\n"
                "        print('     0x200003 \"myhttp\": (\"myhttp\" \"myhttp\")  1440x900+0+0  +0+0')\n"
                "else:\n"
                "    print('xwininfo: Window id: 0x200003 \"myhttp\"')\n"
                "    print('  Width: 1440')\n"
                "    print('  Height: 900')\n"
                "    print('  Map State: IsViewable')\n"
            ),
        )
        xprop = self._write_script(
            bin_dir / "xprop",
            (
                "print('_NET_WM_NAME(UTF8_STRING) = \"myhttp\"')\n"
                "print('_NET_WM_PID:  not found.')\n"
            ),
        )
        xwd = self._write_script(
            bin_dir / "xwd",
            (
                "import struct, sys\n"
                "fields = [0] * 25\n"
                "fields[0] = 100\n"
                "fields[1] = 7\n"
                "fields[11] = 32\n"
                "header = struct.pack('>25I', *fields)\n"
                "pixels = b''.join(struct.pack('>I', c) for c in ([0x12141CFF, 0x9B98F8FF] * 16))\n"
                "sys.stdout.buffer.write(header + pixels)\n"
            ),
        )
        convert = self._write_script(
            bin_dir / "convert",
            (
                "from pathlib import Path\n"
                "import sys\n"
                "raw = sys.stdin.buffer.read()\n"
                "assert len(raw) > 100\n"
                "out = sys.argv[-1]\n"
                "assert out.startswith('png:')\n"
                "Path(out[4:]).write_bytes(b'\\x89PNG\\r\\n\\x1a\\nfake-png')\n"
            ),
        )
        return {
            "xvfb": xvfb,
            "xwininfo": xwininfo,
            "xprop": xprop,
            "xwd": xwd,
            "convert": convert,
            "magick": None,
            "import": None,
        }

    def test_xvfb_driver_lifecycle_rss_capture_and_cleanup(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tools = self._make_fake_toolchain(root)
            app = Path(
                self._write_script(
                    root / "fake-app",
                    (
                        "from pathlib import Path\n"
                        "import os, time\n"
                        "assert os.environ.get('DISPLAY') == ':77'\n"
                        "assert 'WAYLAND_DISPLAY' not in os.environ\n"
                        f"Path({str(root / 'window-mapped')!r}).write_text('ok', encoding='utf-8')\n"
                        "time.sleep(30)\n"
                    ),
                )
            )
            workspace = root / "desktop.json"
            sd.write_private_json(workspace, sd.make_smoke_workspace())
            shot = root / "evidence" / "janela.png"

            with sd.XvfbDriver(tools=tools) as driver:
                self.assertEqual(driver.display, ":77")
                xvfb_pid = driver._process.pid
                measured = driver.open_window(
                    binary=app,
                    workspace_path=workspace,
                    sandbox_dir=root / "sandbox",
                    screenshot_path=shot,
                    timeout_s=5.0,
                )
                self.assertEqual(measured.title, "myhttp")
                self.assertGreater(measured.startup_ms, 0.0)
                self.assertGreater(measured.rss_kib, 0)
                self.assertGreaterEqual(measured.peak_rss_kib, measured.rss_kib)
                self.assertTrue(measured.process_alive)
                self.assertTrue(shot.is_file())
                self.assertEqual(shot.read_bytes()[:8], sd.PNG_SIGNATURE)

            with self.assertRaises(ProcessLookupError):
                os.kill(xvfb_pid, 0)

    def test_xvfb_driver_reports_early_app_exit_and_cleans_up_xvfb(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tools = self._make_fake_toolchain(root)
            failing_app = Path(
                self._write_script(
                    root / "crashing-app",
                    (
                        "import sys\n"
                        f"sys.stderr.write('erro fatal {sd.SYNTHETIC_TOKEN}\\n')\n"
                        "sys.exit(3)\n"
                    ),
                )
            )
            workspace = root / "desktop.json"
            sd.write_private_json(workspace, sd.make_smoke_workspace())

            with sd.XvfbDriver(tools=tools) as driver:
                xvfb_pid = driver._process.pid
                with self.assertRaises(RuntimeError) as ctx:
                    driver.open_window(
                        binary=failing_app,
                        workspace_path=workspace,
                        sandbox_dir=root / "sandbox",
                        timeout_s=5.0,
                    )
                self.assertIn("código 3", str(ctx.exception))
                self.assertNotIn(sd.SYNTHETIC_TOKEN, str(ctx.exception))
                self.assertIn("[redigido]", str(ctx.exception))

            with self.assertRaises(ProcessLookupError):
                os.kill(xvfb_pid, 0)


if __name__ == "__main__":
    unittest.main()
