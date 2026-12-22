#!/usr/bin/env python3
"""Executa smoke test e medição de desempenho da janela Rust no Xvfb."""

import argparse
from collections import namedtuple
import json
import os
from pathlib import Path
import platform
import re
import select
import shutil
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import time

try:
    from tools import benchmark as bench
except ImportError:
    import benchmark as bench

SYNTHETIC_TOKEN = "token-sintetico-smoke-desktop"
EXPECTED_TITLE = "myhttp"
XVFB_SCREEN = "1600x1000x24"
DEFAULT_SIZES = bench.DEFAULT_SIZES
DEFAULT_RUNS = 3
DEFAULT_TIMEOUT_S = 60.0
POLL_INTERVAL_S = 0.025
MIN_WINDOW_SIZE = 200
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
STAGE_SCREENSHOTS = {
    "workspace-v2": "workspace-v2.png",
    "missing-file": "arquivo-ausente.png",
    "corrupted-file": "arquivo-corrompido.png",
}
STAGES = tuple(STAGE_SCREENSHOTS)
CORRUPTED_BYTES = b'{"version": 2, "collections": [arquivo-corrompido\n'
IGNORED_SANDBOX_DIRS = ("home", "xdg-data", "logs")
REQUIRED_TOOLS = ("Xvfb", "xwininfo", "xprop", "xwd", "convert")

WindowMeasurement = namedtuple(
    "WindowMeasurement", "window_id title startup_ms rss_kib peak_rss_kib screenshot_bytes", defaults=(None,)
)


def redact(text):
    return (text or "").replace(SYNTHETIC_TOKEN, "[redigido]")


def make_smoke_workspace():
    doc = bench.make_workspace(1)
    doc["active_environment"] = "smoke-env"
    doc["environments"] = [{
        "id": "smoke-env", "name": "Local sintético",
        "variables": {"baseUrl": "http://127.0.0.1:9", "token": SYNTHETIC_TOKEN},
        "desktop_secret_variables": ["token"],
    }]
    doc["collections"][0]["requests"][0].update({"url": "{{baseUrl}}/status", "auth_type": "Bearer", "auth_value": "{{token}}"})
    return doc


def write_private_bytes(path, content):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        os.fchmod(fd, 0o600)
        os.write(fd, content)
    finally:
        os.close(fd)


def write_private_json(path, document):
    write_private_bytes(path, (json.dumps(document, ensure_ascii=False, indent=2) + "\n").encode("utf-8"))


def _siblings(directory):
    return tuple(sorted(e.name for e in directory.iterdir() if e.name not in IGNORED_SANDBOX_DIRS))


def snapshot_file(path, directory):
    meta = path.lstat()
    if not stat.S_ISREG(meta.st_mode):
        raise RuntimeError(f"Arquivo de teste não é regular: {path}")
    return (path.read_bytes(), stat.S_IMODE(meta.st_mode), meta.st_ino, meta.st_mtime_ns, meta.st_size, _siblings(directory))


def verify_file_unchanged(path, directory, before):
    content, mode, inode, mtime_ns, size, siblings = before
    try:
        meta = path.lstat()
    except FileNotFoundError:
        return f"o arquivo {path.name} foi removido"
    checks = (
        (not stat.S_ISREG(meta.st_mode), f"o arquivo {path.name} deixou de ser regular"),
        (path.read_bytes() != content, f"o conteúdo de {path.name} foi alterado"),
        (meta.st_ino != inode, f"o arquivo {path.name} foi substituído (inode alterado)"),
        (stat.S_IMODE(meta.st_mode) != mode, f"a permissão de {path.name} mudou de {mode:04o} para {stat.S_IMODE(meta.st_mode):04o}"),
        (meta.st_mtime_ns != mtime_ns or meta.st_size != size, f"os metadados de {path.name} foram modificados"),
    )
    for failed, message in checks:
        if failed:
            return message
    cur_siblings = _siblings(directory)
    if cur_siblings != siblings:
        return f"arquivos extras criados ao lado de {path.name}: {sorted(set(cur_siblings) - set(siblings))}"
    return None


def read_process_rss_kib(pid, proc_root=Path("/proc")):
    try:
        text = (Path(proc_root) / str(pid) / "status").read_text(encoding="utf-8")
    except OSError as error:
        raise RuntimeError(f"Não foi possível ler RSS do processo {pid}: {error}") from error
    values = {k.strip(): int(v.strip().split()[0]) for line in text.splitlines() for k, s, v in [line.partition(":")] if s and k.strip() in ("VmRSS", "VmHWM") and v.strip()}
    if "VmRSS" not in values:
        raise RuntimeError("Campo VmRSS ausente em /proc/<pid>/status.")
    return values["VmRSS"], max(values["VmRSS"], values.get("VmHWM", values["VmRSS"]))


def xwd_has_visible_content(xwd_bytes):
    if len(xwd_bytes) < 100:
        return False
    fields = struct.unpack(">25I", xwd_bytes[:100])
    header_size, version, bpp, ncolors = fields[0], fields[1], fields[11], fields[19]
    offset_start = header_size + ncolors * 12
    if version != 7 or header_size < 100 or offset_start >= len(xwd_bytes):
        return False
    pixels = memoryview(xwd_bytes)[offset_start:]
    if len(pixels) < 16:
        return False
    step = 4 if bpp == 32 else max(1, bpp // 8)
    stride = max(step, (len(pixels) // (step * 4096)) * step)
    distinct = set()
    for offset in range(0, len(pixels) - step + 1, stride):
        distinct.add(bytes(pixels[offset : offset + min(3, step)]))
        if len(distinct) >= 2:
            return True
    return False


def terminate_process(process, label="processo", timeout_s=5.0):
    if process is None:
        return
    try:
        if process.poll() is None:
            for sig in (signal.SIGTERM, signal.SIGKILL):
                try:
                    os.killpg(process.pid, sig)
                except OSError:
                    try:
                        process.send_signal(sig)
                    except ProcessLookupError:
                        pass
                try:
                    process.wait(timeout=timeout_s)
                    break
                except subprocess.TimeoutExpired:
                    if sig == signal.SIGKILL:
                        raise RuntimeError(f"Não foi possível encerrar {label} (PID {process.pid}).")
        else:
            process.wait(timeout=1)
    finally:
        for stream in (process.stdin, process.stdout, process.stderr):
            if stream is not None:
                stream.close()


def _log_detail(log_path):
    try:
        tail = redact(Path(log_path).read_text(encoding="utf-8", errors="replace").strip())[-1000:]
    except OSError:
        return ""
    return f" Saída: {tail}" if tail else ""


def resolve_display_tools(which=shutil.which):
    resolved = {cmd.lower(): which(cmd) for cmd in REQUIRED_TOOLS}
    missing = [cmd for cmd in REQUIRED_TOOLS if not resolved[cmd.lower()]]
    if missing:
        raise RuntimeError(f"Ferramentas gráficas ausentes para o smoke test: {', '.join(missing)}.")
    return resolved


class XvfbDriver:
    """Gerencia o Xvfb e mede a janela até o primeiro quadro com conteúdo visível."""

    def __init__(self, tools=None):
        self.tools = resolve_display_tools() if tools is None else tools
        self.display = self._process = self._temp_dir = self._log_path = None

    def __enter__(self):
        self._temp_dir = tempfile.TemporaryDirectory(prefix="myhttp-xvfb-")
        self._log_path = Path(self._temp_dir.name) / "xvfb.log"
        read_fd, write_fd = os.pipe()
        try:
            with self._log_path.open("wb") as log_handle:
                self._process = subprocess.Popen(
                    [
                        self.tools["xvfb"], "-displayfd", str(write_fd), "-screen", "0", XVFB_SCREEN,
                        "-nolisten", "tcp", "-ac", "+extension", "RANDR", "+extension", "RENDER", "+extension", "GLX",
                    ],
                    stdin=subprocess.DEVNULL, stdout=log_handle, stderr=subprocess.STDOUT,
                    pass_fds=(write_fd,), start_new_session=True,
                )
        except Exception:
            os.close(read_fd)
            os.close(write_fd)
            self.close()
            raise
        os.close(write_fd)
        chunks, deadline = [], time.perf_counter() + 15.0
        try:
            while time.perf_counter() < deadline and self._process.poll() is None:
                if select.select([read_fd], [], [], min(0.2, max(0.05, deadline - time.perf_counter())))[0]:
                    data = os.read(read_fd, 128)
                    if not data:
                        break
                    chunks.append(data)
                    if b"\n" in data:
                        break
        finally:
            os.close(read_fd)
        display_raw = b"".join(chunks).decode("utf-8", errors="replace").strip()
        if not display_raw.isdigit() or self._process.poll() is not None:
            code, detail = self._process.poll(), _log_detail(self._log_path)
            self.close()
            raise RuntimeError(f"Falha ao iniciar o Xvfb (código {code}, display {display_raw!r}).{detail}")
        self.display = f":{display_raw}"
        return self

    def __exit__(self, *_exc):
        self.close()
        return False

    def close(self):
        try:
            terminate_process(self._process, label="Xvfb")
        finally:
            self._process = self.display = None
            if self._temp_dir is not None:
                self._temp_dir.cleanup()
                self._temp_dir = None

    def _ensure_xvfb_alive(self):
        if self._process is None or self._process.poll() is not None:
            code = None if self._process is None else self._process.poll()
            raise RuntimeError(f"Xvfb encerrou inesperadamente (código {code}).{_log_detail(self._log_path) if self._log_path else ''}")

    def _run_x11(self, args, text=True, timeout=5):
        env = {k: v for k, v in os.environ.items() if k != "XAUTHORITY"}
        env["DISPLAY"] = self.display
        try:
            return subprocess.run(args, env=env, capture_output=True, text=text, timeout=timeout, check=False)
        except (subprocess.TimeoutExpired, OSError):
            return None

    def _list_windows(self):
        res = self._run_x11([self.tools["xwininfo"], "-root", "-tree"])
        if not res or res.returncode != 0:
            return []
        root_m = re.search(r"Root window id:\s+(0x[0-9a-fA-F]+)", res.stdout)
        root_id = root_m.group(1).lower() if root_m else None
        out = []
        for line in res.stdout.splitlines():
            m = re.match(r'^\s+(0x[0-9a-fA-F]+)\s+(?:"((?:\\.|[^"\\])*)"|\(has no name\)):\s+', line)
            if m and m.group(1).lower() != root_id:
                out.append((m.group(1).lower(), m.group(2).replace('\\"', '"') if m.group(2) is not None else None))
        return out

    def _inspect_window(self, window_id, inline_title):
        win = self._run_x11([self.tools["xwininfo"], "-id", window_id])
        if not win or win.returncode != 0:
            return None
        state = re.search(r"^\s*Map State:\s*(\S+)", win.stdout, re.MULTILINE)
        w = re.search(r"^\s*Width:\s*(\d+)", win.stdout, re.MULTILINE)
        h = re.search(r"^\s*Height:\s*(\d+)", win.stdout, re.MULTILINE)
        if not (state and state.group(1) == "IsViewable" and w and h and int(w.group(1)) >= MIN_WINDOW_SIZE and int(h.group(1)) >= MIN_WINDOW_SIZE):
            return None
        prop = self._run_x11([self.tools["xprop"], "-id", window_id, "_NET_WM_NAME", "WM_NAME", "_NET_WM_PID"])
        prop_out = prop.stdout if prop and prop.returncode == 0 else ""
        net = re.search(r'_NET_WM_NAME\([^)]+\)\s*=\s*"((?:\\.|[^"\\])*)"', prop_out)
        wm = re.search(r'\bWM_NAME\([^)]+\)\s*=\s*"((?:\\.|[^"\\])*)"', prop_out)
        pid_m = re.search(r"_NET_WM_PID\([^)]+\)\s*=\s*(\d+)", prop_out)
        title = (net.group(1).replace('\\"', '"') if net else None) or (wm.group(1).replace('\\"', '"') if wm else None) or inline_title
        return {"window_id": window_id, "title": title, "pid": int(pid_m.group(1)) if pid_m else None}

    def _dump_xwd(self, target_window):
        target = ["-root"] if target_window == "root" else ["-id", target_window]
        res = self._run_x11([self.tools["xwd"], *target, "-silent"], text=False, timeout=10)
        if res is None:
            return None, "falha ou tempo limite ao executar xwd"
        return (res.stdout, "") if res.returncode == 0 and res.stdout else (None, res.stderr.decode("utf-8", "replace").strip())

    def _save_png(self, xwd_bytes, destination):
        destination.parent.mkdir(parents=True, exist_ok=True)
        try:
            conv = subprocess.run(
                [self.tools["convert"], "xwd:-", "-alpha", "off", f"png:{destination}"],
                input=xwd_bytes, capture_output=True, timeout=15, check=False,
            )
        except (subprocess.TimeoutExpired, OSError) as error:
            raise RuntimeError(f"Falha ao converter XWD para PNG: {error}") from error
        if conv.returncode != 0:
            raise RuntimeError(f"Falha ao converter XWD para PNG: {conv.stderr.decode('utf-8', 'replace').strip()}")
        if not destination.is_file() or destination.stat().st_size <= len(PNG_SIGNATURE) or destination.read_bytes()[:8] != PNG_SIGNATURE:
            raise RuntimeError(f"Captura de tela inválida em {destination}.")
        return destination.stat().st_size

    def _save_diagnostic(self, destination, xwd_bytes=None):
        if destination is not None:
            try:
                data = xwd_bytes if xwd_bytes is not None else self._dump_xwd("root")[0]
                if data:
                    self._save_png(data, destination)
            except RuntimeError:
                pass

    def open_window(
        self, binary, workspace_path, sandbox_dir,
        screenshot_path=None, diagnostic_screenshot_path=None, timeout_s=DEFAULT_TIMEOUT_S,
    ):
        self._ensure_xvfb_alive()
        home_dir, xdg_dir, logs_dir = sandbox_dir / "home", sandbox_dir / "xdg-data", sandbox_dir / "logs"
        for folder in (home_dir, xdg_dir, logs_dir):
            folder.mkdir(parents=True, exist_ok=True)
        log_path = logs_dir / "window.log"
        existing_ids = {wid for wid, _ in self._list_windows()}
        env = {k: v for k, v in os.environ.items() if k not in ("WAYLAND_DISPLAY", "XAUTHORITY")}
        env.update({"DISPLAY": self.display, "HOME": str(home_dir), "XDG_DATA_HOME": str(xdg_dir), "GPUI_X11_SCALE_FACTOR": "1", "NO_PROXY": "127.0.0.1,localhost"})
        process = None

        def check_alive(phase):
            if process.poll() is not None:
                raise RuntimeError(f"O processo encerrou ao {phase} (código {process.returncode}).{_log_detail(log_path)}")

        try:
            started = time.perf_counter()
            with log_path.open("wb") as log_handle:
                try:
                    process = subprocess.Popen(
                        [str(binary), str(workspace_path)],
                        stdin=subprocess.DEVNULL, stdout=log_handle, stderr=subprocess.STDOUT,
                        env=env, start_new_session=True,
                    )
                except OSError as error:
                    raise RuntimeError(f"Falha ao executar o binário da janela: {error}") from error

            deadline = started + timeout_s
            matched, observed = None, set()
            while time.perf_counter() < deadline and matched is None:
                self._ensure_xvfb_alive()
                check_alive("abrir")
                for wid, inline_title in self._list_windows():
                    if wid in existing_ids:
                        continue
                    info = self._inspect_window(wid, inline_title)
                    if info is None or (info["pid"] is not None and info["pid"] != process.pid):
                        continue
                    if info["title"]:
                        observed.add(info["title"])
                    if info["title"] == EXPECTED_TITLE:
                        matched = info
                        break
                if matched is None:
                    time.sleep(POLL_INTERVAL_S)
            if matched is None:
                self._save_diagnostic(diagnostic_screenshot_path)
                seen = f" Títulos vistos: {sorted(observed)!r}." if observed else ""
                raise RuntimeError(f"Tempo limite ({timeout_s:g}s) esperando a janela {EXPECTED_TITLE!r}.{seen}{_log_detail(log_path)}")

            # Mesmo sinal no smoke e na medição: primeiro quadro com conteúdo visível.
            frame_xwd = last_xwd = None
            last_error = ""
            while True:
                self._ensure_xvfb_alive()
                check_alive("desenhar conteúdo")
                xwd_bytes, xwd_err = self._dump_xwd(matched["window_id"])
                if xwd_bytes:
                    last_xwd = xwd_bytes
                    if xwd_has_visible_content(xwd_bytes):
                        frame_xwd = xwd_bytes
                        break
                elif xwd_err:
                    last_error = xwd_err
                if time.perf_counter() >= deadline:
                    break
                time.sleep(POLL_INTERVAL_S)
            if frame_xwd is None:
                self._save_diagnostic(diagnostic_screenshot_path, last_xwd)
                reason = "janela permaneceu vazia" if last_xwd is not None else f"falha ao capturar: {last_error}"
                raise RuntimeError(f"Tempo limite ({timeout_s:g}s) esperando conteúdo visível na janela {EXPECTED_TITLE!r} ({reason}).{_log_detail(log_path)}")

            startup_ms = (time.perf_counter() - started) * 1000
            check_alive("desenhar")
            rss_kib, peak_rss_kib = read_process_rss_kib(process.pid)
            shot_bytes = self._save_png(frame_xwd, screenshot_path) if screenshot_path is not None else None
            if screenshot_path is not None:
                check_alive("capturar")
            return WindowMeasurement(matched["window_id"], matched["title"], startup_ms, rss_kib, peak_rss_kib, shot_bytes)
        finally:
            terminate_process(process, label=binary.name)


def run_smoke(driver, binary, evidence_dir, timeout_s=DEFAULT_TIMEOUT_S):
    stages = []
    for name, shot_name in STAGE_SCREENSHOTS.items():
        started = time.perf_counter()
        with tempfile.TemporaryDirectory(prefix=f"myhttp-{name}-") as temp_dir:
            root = Path(temp_dir)
            if name == "workspace-v2":
                ws_path = root / "desktop.json"
                write_private_json(ws_path, make_smoke_workspace())
                before = snapshot_file(ws_path, root)
            elif name == "missing-file":
                ws_path, before = root / "ausente" / "desktop.json", None
            else:
                ws_path = root / "corrompido.json"
                write_private_bytes(ws_path, CORRUPTED_BYTES)
                before = snapshot_file(ws_path, root)

            def verify():
                if name == "missing-file":
                    created = ws_path.exists()
                    return {"file_created": created}, ("o arquivo ausente foi criado sem salvamento" if created else None)
                err = verify_file_unchanged(ws_path, root, before)
                if name == "corrupted-file":
                    return {"corrupted_file_unchanged": err is None}, (f"arquivo corrompido foi alterado: {err}" if err else None)
                return {"workspace_unchanged": err is None}, err

            try:
                measured = driver.open_window(binary, ws_path, root, evidence_dir / shot_name, evidence_dir / f"falha-{shot_name}", timeout_s)
            except RuntimeError as error:
                details = {"error": redact(str(error))}
                _, post_err = verify()
                if post_err:
                    details["file_error"] = post_err
                stages.append({"stage": name, "result": "failed", "duration_ms": round((time.perf_counter() - started) * 1000, 3), "details": details})
                return False, stages
            extra, err = verify()
            details = {
                "window_id": measured.window_id, "title": measured.title, "startup_ms": round(measured.startup_ms, 3),
                "rss_kib": measured.rss_kib, "peak_rss_kib": measured.peak_rss_kib,
                "screenshot": shot_name, "screenshot_bytes": measured.screenshot_bytes, **extra,
            }
            if err is not None:
                details["error"] = err
            stages.append({"stage": name, "result": "passed" if err is None else "failed", "duration_ms": round((time.perf_counter() - started) * 1000, 3), "details": details})
            if err is not None:
                return False, stages
    return True, stages


def write_smoke_evidence(evidence_dir, success, stages, top_error=None):
    evidence_dir.mkdir(parents=True, exist_ok=True)
    done = {entry["stage"] for entry in stages}
    full = list(stages) + [{"stage": s, "result": "skipped", "duration_ms": 0, "details": {}} for s in STAGES if s not in done]
    doc = {"success": success, "expected_title": EXPECTED_TITLE, "stages": full}
    if top_error is not None:
        doc["error"] = redact(str(top_error))
    bench.write_output(evidence_dir / "smoke-desktop.json", json.dumps(doc, ensure_ascii=False, indent=2) + "\n")


def run_benchmark(driver, binary, sizes=DEFAULT_SIZES, runs=DEFAULT_RUNS, timeout_s=DEFAULT_TIMEOUT_S):
    rustc = shutil.which("rustc")
    env = {
        "cpu": bench.read_cpu(), "cpu_cores": os.cpu_count(),
        "memory_total_mib": bench.read_memory_total_mib(), "distro": bench.read_distro(),
        "kernel": platform.release(), "package": binary.name,
        "binary_bytes": binary.stat().st_size if binary.is_file() else None,
        "rustc": bench.command_version(rustc, ["--version"]) if rustc else None,
        "display_server": f"Xvfb ({XVFB_SCREEN})",
    }
    results = []
    with tempfile.TemporaryDirectory(prefix="myhttp-desktop-bench-") as directory:
        root = Path(directory)
        for size in sizes:
            ws_path = root / f"workspace-{size}.json"
            write_private_json(ws_path, bench.make_workspace(size))
            samples = [driver.open_window(binary, ws_path, root / f"run-{size}-{i}", timeout_s=timeout_s) for i in range(runs)]
            times = [m.startup_ms for m in samples]
            rss_list, peaks = [m.rss_kib for m in samples], [m.peak_rss_kib for m in samples]
            timing = bench.summarize_times(times)
            results.append({
                "requests": size, "workspace_bytes": ws_path.stat().st_size, "runs": runs,
                "startup_ms": {"samples": [round(v, 3) for v in times], "p50_ms": round(timing["p50_ms"], 3), "p95_ms": round(timing["p95_ms"], 3)},
                "rss_kib": {
                    "samples": rss_list, "peak_samples": peaks,
                    "p50_kib": round(bench.percentile(rss_list, 0.5), 3),
                    "p95_kib": round(bench.percentile(rss_list, 0.95), 3),
                    "peak": max(max(rss_list), max(peaks)),
                },
            })
    return {
        "environment": env,
        "parameters": {
            "sizes_requests": list(sizes), "runs": runs, "expected_title": EXPECTED_TITLE,
            "rss_method": "/proc/<pid>/status (VmRSS no primeiro quadro com conteúdo e VmHWM de pico)", "rss_unit": "KiB",
        },
        "results": results,
    }


def format_markdown(report):
    env = report["environment"]
    memory = f"{env['memory_total_mib']:g} MiB" if env["memory_total_mib"] is not None else "desconhecida"
    size_b = env.get("binary_bytes")
    size_text = f" ({size_b / (1024 * 1024):.2f} MiB)" if isinstance(size_b, int) else ""
    lines = [
        "# Referência de desempenho da janela Rust", "", "## Ambiente", "",
        f"- CPU: {env['cpu']} ({env['cpu_cores']} núcleos lógicos)",
        f"- Memória total: {memory}", f"- Distro: {env['distro']}", f"- Kernel: {env['kernel']}",
        f"- Pacote: {(env['package'] or 'desconhecido')}{size_text}",
        f"- rustc: {env['rustc'] or 'indisponível'}", f"- Servidor gráfico: {env.get('display_server') or 'Xvfb'}", "",
        f"Repetições por tamanho de coleção: {report['parameters']['runs']}.", "",
        "| Requisições | Abertura p50 (ms) | Abertura p95 (ms) | RSS p50 (MiB) | RSS p95 (MiB) | Pico RSS (MiB) |",
        "| ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for item in report["results"]:
        t, r = item["startup_ms"], item["rss_kib"]
        lines.append(f"| {item['requests']} | {t['p50_ms']:.2f} | {t['p95_ms']:.2f} | {r['p50_kib'] / 1024:.2f} | {r['p95_kib'] / 1024:.2f} | {r['peak'] / 1024:.2f} |")
    return "\n".join(lines) + "\n"


def main(argv=None, driver_factory=XvfbDriver):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("smoke", "benchmark"), help="Modo: smoke ou benchmark")
    parser.add_argument("binary", type=Path, help="Caminho do binário da janela")
    parser.add_argument("evidence", type=Path, help="Diretório de evidências")
    args = parser.parse_args(argv)

    binary = args.binary.resolve()
    args.evidence.mkdir(parents=True, exist_ok=True)
    if not binary.is_file() or not os.access(binary, os.X_OK):
        message = f"Binário da janela indisponível ou sem permissão de execução: {binary}"
        if args.mode == "smoke":
            write_smoke_evidence(args.evidence, False, [], top_error=message)
        print(message, file=sys.stderr)
        return 1

    def _on_sigterm(*_):
        raise KeyboardInterrupt("Encerrado por SIGTERM.")

    previous = None
    try:
        previous = signal.signal(signal.SIGTERM, _on_sigterm)
    except ValueError:
        pass
    stages = []
    try:
        with driver_factory() as driver:
            if args.mode == "smoke":
                passed, stages = run_smoke(driver, binary, args.evidence)
                write_smoke_evidence(args.evidence, passed, stages)
                if not passed:
                    failed = next((s for s in stages if s["result"] == "failed"), None)
                    print(f"Falha em {failed['stage']}: {failed['details']}" if failed else "Smoke test falhou.", file=sys.stderr)
                    return 1
                print("Smoke test da janela aprovado: workspace v2, arquivo ausente e arquivo corrompido intacto.")
                return 0
            report = run_benchmark(driver, binary)
            bench.write_output(args.evidence / "benchmark-desktop.json", json.dumps(report, ensure_ascii=False, indent=2) + "\n")
            bench.write_output(args.evidence / "benchmark-desktop.md", format_markdown(report))
            print(f"Medição da janela aprovada para {len(DEFAULT_SIZES)} tamanhos de coleção.")
            return 0
    except RuntimeError as error:
        if args.mode == "smoke":
            write_smoke_evidence(args.evidence, False, stages, top_error=error)
        print(f"Falha na execução da janela: {redact(str(error))}", file=sys.stderr)
        return 1
    finally:
        if previous is not None:
            signal.signal(signal.SIGTERM, previous)


if __name__ == "__main__":
    raise SystemExit(main())
