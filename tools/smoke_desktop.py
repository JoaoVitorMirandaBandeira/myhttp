#!/usr/bin/env python3
"""Executa smoke test e referência de desempenho da janela Rust no Xvfb."""

import argparse
from dataclasses import dataclass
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
import threading
import time

SYNTHETIC_TOKEN = "token-sintetico-smoke-desktop"
EXPECTED_TITLE = "myhttp"
XVFB_SCREEN = "1600x1000x24"
DEFAULT_SIZES = (100, 1000, 10000)
DEFAULT_RUNS = 3
DEFAULT_TIMEOUT_S = 60.0
RENDER_SETTLE_TIMEOUT_S = 3.0
POLL_INTERVAL_S = 0.025
MIN_WINDOW_WIDTH = 200
MIN_WINDOW_HEIGHT = 200
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
STAGES = (
    "workspace-v2",
    "missing-file",
    "corrupted-file",
)
STAGE_SCREENSHOTS = {
    "workspace-v2": "workspace-v2.png",
    "missing-file": "arquivo-ausente.png",
    "corrupted-file": "arquivo-corrompido.png",
}
CORRUPTED_BYTES = b'{"version": 2, "collections": [arquivo-corrompido\n'

_TREE_CHILD_RE = re.compile(
    r'^\s+(0x[0-9a-fA-F]+)\s+(?:"((?:\\.|[^"\\])*)"|\(has no name\)):\s+'
)
_ROOT_ID_RE = re.compile(r"Root window id:\s+(0x[0-9a-fA-F]+)")
_HEADER_TITLE_RE = re.compile(
    r'^xwininfo:\s+Window id:\s+0x[0-9a-fA-F]+\s+"((?:\\.|[^"\\])*)"',
    re.MULTILINE,
)
_MAP_STATE_RE = re.compile(r"^\s*Map State:\s*(\S+)", re.MULTILINE)
_WIDTH_RE = re.compile(r"^\s*Width:\s*(\d+)", re.MULTILINE)
_HEIGHT_RE = re.compile(r"^\s*Height:\s*(\d+)", re.MULTILINE)
_XPROP_STRING_RE = re.compile(
    r'^(?P<name>_NET_WM_NAME|WM_NAME)\([^)]+\)\s*=\s*"(?P<value>(?:\\.|[^"\\])*)"'
)
_XPROP_PID_RE = re.compile(r"^_NET_WM_PID\([^)]+\)\s*=\s*(\d+)")


@dataclass(frozen=True)
class FileSnapshot:
    content: bytes
    mode: int
    inode: int
    mtime_ns: int
    size: int
    siblings: tuple[str, ...]


@dataclass(frozen=True)
class WindowMeasurement:
    window_id: str
    title: str
    startup_ms: float
    rss_kib: int
    peak_rss_kib: int
    process_alive: bool
    screenshot_bytes: int | None = None


def redact(text):
    return (text or "").replace(SYNTHETIC_TOKEN, "[redigido]")


def unescape_x11_string(raw):
    output = []
    index = 0
    length = len(raw)
    while index < length:
        char = raw[index]
        if char == "\\" and index + 1 < length:
            nxt = raw[index + 1]
            if nxt == "n":
                output.append("\n")
            elif nxt == "t":
                output.append("\t")
            elif nxt == "r":
                output.append("\r")
            else:
                output.append(nxt)
            index += 2
            continue
        output.append(char)
        index += 1
    return "".join(output)


def percentile(samples, fraction):
    """Percentil por interpolação linear entre amostras ordenadas."""
    if not samples:
        raise ValueError("A lista de amostras não pode ser vazia.")
    if not 0 <= fraction <= 1:
        raise ValueError("O percentil deve estar entre 0 e 1.")
    ordered = sorted(samples)
    position = (len(ordered) - 1) * fraction
    lower = int(position)
    upper = min(lower + 1, len(ordered) - 1)
    weight = position - lower
    return ordered[lower] + (ordered[upper] - ordered[lower]) * weight


def summarize_times(samples_ms):
    return {
        "p50_ms": percentile(samples_ms, 0.5),
        "p95_ms": percentile(samples_ms, 0.95),
    }


def summarize_rss(samples_kib, peak_samples_kib=None):
    peaks = peak_samples_kib if peak_samples_kib else samples_kib
    return {
        "p50_kib": percentile(samples_kib, 0.5),
        "p95_kib": percentile(samples_kib, 0.95),
        "peak": max(max(samples_kib), max(peaks)),
    }


def make_smoke_workspace():
    return {
        "version": 2,
        "active_environment": "smoke-env",
        "environments": [
            {
                "id": "smoke-env",
                "name": "Local sintético",
                "variables": {
                    "baseUrl": "http://127.0.0.1:9",
                    "token": SYNTHETIC_TOKEN,
                },
                "desktop_secret_variables": ["token"],
            }
        ],
        "collections": [
            {
                "id": "smoke-col",
                "name": "Smoke da janela",
                "folders": [
                    {
                        "id": "smoke-folder",
                        "path": "Autenticação",
                    }
                ],
                "variables": {},
                "requests": [
                    {
                        "id": "smoke-req-0001",
                        "name": "Consultar status",
                        "method": "GET",
                        "url": "{{baseUrl}}/status",
                        "headers": "Accept: application/json",
                        "params": "",
                        "body_type": "Nenhum",
                        "body": "",
                        "auth_type": "Bearer",
                        "auth_name": "",
                        "auth_value": "{{token}}",
                        "folder": "Autenticação",
                    }
                ],
            }
        ],
    }


def make_workspace(request_count):
    requests = [
        {
            "id": f"bench-{index:05d}",
            "name": f"Requisição {index + 1}",
            "method": "GET",
            "url": f"http://127.0.0.1:9/items/{index + 1}",
            "headers": "Accept: application/json",
            "params": "",
            "body_type": "Nenhum",
            "body": "",
            "auth_type": "Nenhuma",
            "auth_name": "",
            "auth_value": "",
            "folder": f"Pasta {index % 10}",
        }
        for index in range(request_count)
    ]
    return {
        "version": 2,
        "active_environment": "",
        "environments": [],
        "collections": [
            {
                "id": "benchmark",
                "name": "Benchmark sintético",
                "variables": {},
                "requests": requests,
            }
        ],
    }


def write_private_bytes(path, content):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        os.write(fd, content)
    finally:
        os.close(fd)
    os.chmod(path, 0o600)


def write_private_json(path, document):
    encoded = (json.dumps(document, ensure_ascii=False, indent=2) + "\n").encode(
        "utf-8"
    )
    write_private_bytes(path, encoded)


def snapshot_file(path, directory, ignored_names=("home", "xdg-data", "logs")):
    metadata = path.lstat()
    if not stat.S_ISREG(metadata.st_mode):
        raise RuntimeError(f"Arquivo de teste não é regular: {path}")
    siblings = tuple(
        sorted(
            entry.name
            for entry in directory.iterdir()
            if entry.name not in ignored_names
        )
    )
    return FileSnapshot(
        content=path.read_bytes(),
        mode=stat.S_IMODE(metadata.st_mode),
        inode=metadata.st_ino,
        mtime_ns=metadata.st_mtime_ns,
        size=metadata.st_size,
        siblings=siblings,
    )


def verify_file_unchanged(
    path, directory, before, ignored_names=("home", "xdg-data", "logs")
):
    try:
        metadata = path.lstat()
    except FileNotFoundError:
        return f"o arquivo {path.name} foi removido"
    if not stat.S_ISREG(metadata.st_mode):
        return f"o arquivo {path.name} deixou de ser um arquivo regular"
    current_bytes = path.read_bytes()
    if current_bytes != before.content:
        return f"o conteúdo de {path.name} foi alterado"
    if metadata.st_ino != before.inode:
        return f"o arquivo {path.name} foi substituído (inode alterado)"
    if stat.S_IMODE(metadata.st_mode) != before.mode:
        return (
            f"a permissão de {path.name} mudou de {before.mode:04o} "
            f"para {stat.S_IMODE(metadata.st_mode):04o}"
        )
    if metadata.st_mtime_ns != before.mtime_ns or metadata.st_size != before.size:
        return f"os metadados de {path.name} foram modificados"
    siblings = tuple(
        sorted(
            entry.name
            for entry in directory.iterdir()
            if entry.name not in ignored_names
        )
    )
    if siblings != before.siblings:
        created = sorted(set(siblings) - set(before.siblings))
        return f"arquivos extras foram criados ao lado de {path.name}: {created}"
    return None


def build_isolated_env(display, home_dir, xdg_data_home, base_env=None):
    env = dict(os.environ if base_env is None else base_env)
    env.pop("WAYLAND_DISPLAY", None)
    env.pop("XAUTHORITY", None)
    env["DISPLAY"] = display
    env["HOME"] = str(home_dir)
    env["XDG_DATA_HOME"] = str(xdg_data_home)
    env["GPUI_X11_SCALE_FACTOR"] = "1"
    env["NO_PROXY"] = "127.0.0.1,localhost"
    return env


def parse_proc_status_rss_kib(status_text):
    values = {}
    for line in status_text.splitlines():
        key, separator, rest = line.partition(":")
        if not separator:
            continue
        name = key.strip()
        if name in ("VmRSS", "VmHWM"):
            parts = rest.strip().split()
            if not parts:
                continue
            try:
                values[name] = int(parts[0])
            except ValueError as error:
                raise RuntimeError(
                    f"Valor inválido para {name} em /proc/<pid>/status: {rest!r}"
                ) from error
    if "VmRSS" not in values:
        raise RuntimeError("Campo VmRSS ausente em /proc/<pid>/status.")
    rss_kib = values["VmRSS"]
    peak_kib = max(rss_kib, values.get("VmHWM", rss_kib))
    return rss_kib, peak_kib


def read_process_rss_kib(pid, proc_root=Path("/proc")):
    status_path = Path(proc_root) / str(pid) / "status"
    try:
        content = status_path.read_text(encoding="utf-8")
    except OSError as error:
        reason = error.strerror or type(error).__name__
        raise RuntimeError(
            f"Não foi possível ler RSS do processo {pid} em {status_path}: {reason}"
        ) from error
    return parse_proc_status_rss_kib(content)


def parse_xwininfo_tree(output):
    root_match = _ROOT_ID_RE.search(output)
    root_id = root_match.group(1).lower() if root_match else None
    windows = []
    for line in output.splitlines():
        match = _TREE_CHILD_RE.match(line)
        if not match:
            continue
        window_id = match.group(1).lower()
        if window_id == root_id:
            continue
        raw_title = match.group(2)
        title = unescape_x11_string(raw_title) if raw_title is not None else None
        windows.append((window_id, title))
    return windows


def parse_xwininfo_window(output):
    map_match = _MAP_STATE_RE.search(output)
    width_match = _WIDTH_RE.search(output)
    height_match = _HEIGHT_RE.search(output)
    title_match = _HEADER_TITLE_RE.search(output)
    return {
        "map_state": map_match.group(1) if map_match else None,
        "width": int(width_match.group(1)) if width_match else 0,
        "height": int(height_match.group(1)) if height_match else 0,
        "title": (
            unescape_x11_string(title_match.group(1))
            if title_match is not None
            else None
        ),
    }


def parse_xprop_window(output):
    net_wm_name = None
    wm_name = None
    pid = None
    for line in output.splitlines():
        stripped = line.strip()
        string_match = _XPROP_STRING_RE.match(stripped)
        if string_match:
            prop_name = string_match.group("name")
            value = unescape_x11_string(string_match.group("value"))
            if prop_name == "_NET_WM_NAME":
                net_wm_name = value
            elif prop_name == "WM_NAME":
                wm_name = value
            continue
        pid_match = _XPROP_PID_RE.match(stripped)
        if pid_match:
            pid = int(pid_match.group(1))
    return {
        "title": net_wm_name if net_wm_name is not None else wm_name,
        "pid": pid,
    }


def xwd_has_visible_content(xwd_bytes):
    if len(xwd_bytes) < 100:
        return False
    fields = struct.unpack(">25I", xwd_bytes[:100])
    header_size = fields[0]
    file_version = fields[1]
    bits_per_pixel = fields[11]
    ncolors = fields[19]
    if file_version != 7 or header_size < 100:
        return False
    pixel_offset = header_size + ncolors * 12
    if pixel_offset >= len(xwd_bytes):
        return False
    pixels = memoryview(xwd_bytes)[pixel_offset:]
    if len(pixels) < 16:
        return False
    step = 4 if bits_per_pixel == 32 else max(1, bits_per_pixel // 8)
    distinct = set()
    stride = max(step, (len(pixels) // (step * 4096)) * step)
    for offset in range(0, len(pixels) - step + 1, stride):
        sample = bytes(pixels[offset : offset + min(3, step)])
        if any(sample):
            distinct.add(sample)
            if len(distinct) >= 2:
                return True
    return False


def terminate_process(process, label="processo", timeout_s=5.0):
    if process is None:
        return
    try:
        if process.poll() is None:
            sent = False
            try:
                pgid = os.getpgid(process.pid)
                if pgid == process.pid:
                    os.killpg(pgid, signal.SIGTERM)
                    sent = True
            except ProcessLookupError:
                sent = True
            except OSError:
                sent = False
            if not sent:
                try:
                    process.terminate()
                except ProcessLookupError:
                    pass
            try:
                process.wait(timeout=timeout_s)
            except subprocess.TimeoutExpired:
                killed = False
                try:
                    pgid = os.getpgid(process.pid)
                    if pgid == process.pid:
                        os.killpg(pgid, signal.SIGKILL)
                        killed = True
                except ProcessLookupError:
                    killed = True
                except OSError:
                    killed = False
                if not killed:
                    try:
                        process.kill()
                    except ProcessLookupError:
                        pass
                try:
                    process.wait(timeout=timeout_s)
                except subprocess.TimeoutExpired as error:
                    raise RuntimeError(
                        f"Não foi possível encerrar {label} (PID {process.pid})."
                    ) from error
        else:
            process.wait(timeout=1)
    finally:
        for stream_name in ("stdin", "stdout", "stderr"):
            stream = getattr(process, stream_name, None)
            if stream is not None:
                try:
                    stream.close()
                except OSError:
                    pass


def read_log_tail(log_path, max_chars=1000):
    try:
        content = Path(log_path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""
    return redact(content.strip())[-max_chars:]


def resolve_display_tools(which=shutil.which):
    missing = []
    xvfb = which("Xvfb")
    if not xvfb:
        missing.append("Xvfb (pacote xvfb)")
    xwininfo = which("xwininfo")
    if not xwininfo:
        missing.append("xwininfo (pacote x11-utils)")
    xprop = which("xprop")
    if not xprop:
        missing.append("xprop (pacote x11-utils)")

    xwd = which("xwd")
    convert = which("convert")
    magick = which("magick")
    import_cmd = which("import")
    if not ((xwd and (convert or magick)) or import_cmd):
        missing.append(
            "xwd + convert ou import (pacotes x11-apps e imagemagick)"
        )

    if missing:
        joined = ", ".join(missing)
        raise RuntimeError(
            f"Ferramentas gráficas ausentes para o smoke test da janela: {joined}."
        )
    return {
        "xvfb": xvfb,
        "xwininfo": xwininfo,
        "xprop": xprop,
        "xwd": xwd,
        "convert": convert,
        "magick": magick,
        "import": import_cmd,
    }


class XvfbDriver:
    """Gerencia uma sessão isolada do Xvfb e mede aberturas reais da janela."""

    def __init__(self, tools=None, screen=XVFB_SCREEN, startup_timeout_s=15.0):
        self.tools = resolve_display_tools() if tools is None else tools
        self.screen = screen
        self.startup_timeout_s = startup_timeout_s
        self.display = None
        self._process = None
        self._temp_dir = None
        self._log_path = None

    def __enter__(self):
        self._temp_dir = tempfile.TemporaryDirectory(prefix="myhttp-xvfb-")
        self._log_path = Path(self._temp_dir.name) / "xvfb.log"
        read_fd, write_fd = os.pipe()
        log_handle = self._log_path.open("wb")
        try:
            self._process = subprocess.Popen(
                [
                    self.tools["xvfb"],
                    "-displayfd",
                    str(write_fd),
                    "-screen",
                    "0",
                    self.screen,
                    "-nolisten",
                    "tcp",
                    "-ac",
                    "+extension",
                    "RANDR",
                    "+extension",
                    "RENDER",
                    "+extension",
                    "GLX",
                ],
                stdin=subprocess.DEVNULL,
                stdout=log_handle,
                stderr=subprocess.STDOUT,
                pass_fds=(write_fd,),
                start_new_session=True,
            )
        except Exception:
            os.close(read_fd)
            os.close(write_fd)
            log_handle.close()
            self._cleanup_temp()
            raise
        log_handle.close()
        os.close(write_fd)

        chunks = []
        deadline = time.perf_counter() + self.startup_timeout_s
        try:
            while time.perf_counter() < deadline:
                remaining = max(0.05, deadline - time.perf_counter())
                ready, _, _ = select.select(
                    [read_fd], [], [], min(0.2, remaining)
                )
                if ready:
                    data = os.read(read_fd, 128)
                    if not data:
                        break
                    chunks.append(data)
                    if b"\n" in data:
                        break
                if self._process.poll() is not None:
                    break
        finally:
            os.close(read_fd)

        display_raw = b"".join(chunks).decode("utf-8", errors="replace").strip()
        if not display_raw or not display_raw.isdigit() or self._process.poll() is not None:
            exit_code = self._process.poll()
            log_tail = read_log_tail(self._log_path)
            self.close()
            detail = f" Saída: {log_tail}" if log_tail else ""
            raise RuntimeError(
                f"Falha ao iniciar o Xvfb (código {exit_code}, display {display_raw!r}).{detail}"
            )
        self.display = f":{display_raw}"
        return self

    def __exit__(self, exc_type, exc, tb):
        self.close()
        return False

    def _cleanup_temp(self):
        if self._temp_dir is not None:
            try:
                self._temp_dir.cleanup()
            except OSError:
                pass
            self._temp_dir = None

    def close(self):
        try:
            terminate_process(self._process, label="Xvfb")
        finally:
            self._process = None
            self.display = None
            self._cleanup_temp()

    def _ensure_xvfb_alive(self):
        if self._process is None or self._process.poll() is not None:
            code = None if self._process is None else self._process.poll()
            log_tail = read_log_tail(self._log_path) if self._log_path else ""
            detail = f": {log_tail}" if log_tail else ""
            raise RuntimeError(
                f"Xvfb encerrou inesperadamente durante o teste (código {code}){detail}"
            )

    def _x11_env(self):
        env = dict(os.environ)
        env.pop("XAUTHORITY", None)
        env["DISPLAY"] = self.display
        return env

    def _list_windows(self):
        try:
            result = subprocess.run(
                [self.tools["xwininfo"], "-root", "-tree"],
                env=self._x11_env(),
                capture_output=True,
                text=True,
                timeout=5,
                check=False,
            )
        except (subprocess.TimeoutExpired, OSError):
            return []
        if result.returncode != 0:
            return []
        return parse_xwininfo_tree(result.stdout)

    def _inspect_window(self, window_id, inline_title):
        try:
            win_res = subprocess.run(
                [self.tools["xwininfo"], "-id", window_id],
                env=self._x11_env(),
                capture_output=True,
                text=True,
                timeout=5,
                check=False,
            )
        except (subprocess.TimeoutExpired, OSError):
            return None
        if win_res.returncode != 0:
            return None
        geometry = parse_xwininfo_window(win_res.stdout)
        if (
            geometry["map_state"] != "IsViewable"
            or geometry["width"] < MIN_WINDOW_WIDTH
            or geometry["height"] < MIN_WINDOW_HEIGHT
        ):
            return None

        try:
            prop_res = subprocess.run(
                [
                    self.tools["xprop"],
                    "-id",
                    window_id,
                    "_NET_WM_NAME",
                    "WM_NAME",
                    "_NET_WM_PID",
                ],
                env=self._x11_env(),
                capture_output=True,
                text=True,
                timeout=5,
                check=False,
            )
        except (subprocess.TimeoutExpired, OSError):
            prop_res = None
        props = (
            parse_xprop_window(prop_res.stdout)
            if prop_res is not None and prop_res.returncode == 0
            else {"title": None, "pid": None}
        )
        title = props["title"]
        if title is None:
            title = geometry["title"] if geometry["title"] is not None else inline_title
        return {
            "window_id": window_id,
            "title": title,
            "pid": props["pid"],
        }

    def _capture_png(self, target_window, destination, process):
        destination.parent.mkdir(parents=True, exist_ok=True)
        env = self._x11_env()
        xwd_bin = self.tools.get("xwd")
        convert_bin = self.tools.get("convert")
        magick_bin = self.tools.get("magick")
        import_bin = self.tools.get("import")

        if xwd_bin and (convert_bin or magick_bin):
            xwd_bytes = None
            settle_deadline = time.perf_counter() + RENDER_SETTLE_TIMEOUT_S
            last_error = ""
            while True:
                if process is not None and process.poll() is not None:
                    raise RuntimeError(
                        f"O processo da janela encerrou antes da captura de tela "
                        f"(código {process.returncode})."
                    )
                xwd_arg = (
                    ["-root"]
                    if target_window == "root"
                    else ["-id", target_window]
                )
                try:
                    dump = subprocess.run(
                        [xwd_bin, *xwd_arg, "-silent"],
                        env=env,
                        capture_output=True,
                        timeout=10,
                        check=False,
                    )
                except subprocess.TimeoutExpired as error:
                    raise RuntimeError(
                        "Tempo limite excedido ao capturar janela com xwd."
                    ) from error
                except OSError as error:
                    reason = error.strerror or type(error).__name__
                    raise RuntimeError(
                        f"Falha ao executar xwd: {reason}"
                    ) from error
                if dump.returncode == 0 and dump.stdout:
                    xwd_bytes = dump.stdout
                    if (
                        target_window == "root"
                        or xwd_has_visible_content(xwd_bytes)
                        or time.perf_counter() >= settle_deadline
                    ):
                        break
                else:
                    last_error = dump.stderr.decode("utf-8", errors="replace").strip()
                    if time.perf_counter() >= settle_deadline:
                        break
                time.sleep(0.08)

            if not xwd_bytes:
                raise RuntimeError(
                    f"Falha ao capturar janela {target_window} com xwd: {last_error}"
                )

            converter = (
                [convert_bin, "xwd:-", "-alpha", "off", f"png:{destination}"]
                if convert_bin
                else [
                    magick_bin,
                    "convert",
                    "xwd:-",
                    "-alpha",
                    "off",
                    f"png:{destination}",
                ]
            )
            try:
                conv = subprocess.run(
                    converter,
                    input=xwd_bytes,
                    capture_output=True,
                    timeout=15,
                    check=False,
                )
            except subprocess.TimeoutExpired as error:
                raise RuntimeError(
                    "Tempo limite excedido ao converter XWD para PNG."
                ) from error
            except OSError as error:
                reason = error.strerror or type(error).__name__
                raise RuntimeError(
                    f"Falha ao executar conversor de imagem: {reason}"
                ) from error
            if conv.returncode != 0:
                stderr = conv.stderr.decode("utf-8", errors="replace").strip()
                raise RuntimeError(
                    f"Falha ao converter captura XWD para PNG: {stderr}"
                )
        elif import_bin:
            try:
                imp = subprocess.run(
                    [
                        import_bin,
                        "-window",
                        target_window,
                        "-alpha",
                        "off",
                        f"png:{destination}",
                    ],
                    env=env,
                    capture_output=True,
                    text=True,
                    timeout=15,
                    check=False,
                )
            except subprocess.TimeoutExpired as error:
                raise RuntimeError(
                    "Tempo limite excedido ao capturar tela com import."
                ) from error
            except OSError as error:
                reason = error.strerror or type(error).__name__
                raise RuntimeError(
                    f"Falha ao executar import: {reason}"
                ) from error
            if imp.returncode != 0:
                raise RuntimeError(
                    f"Falha ao capturar tela com import: {imp.stderr.strip()}"
                )
        else:
            raise RuntimeError("Nenhuma ferramenta de captura disponível.")

        if not destination.is_file():
            raise RuntimeError(f"Captura de tela não foi gravada: {destination}")
        header = destination.read_bytes()[:8]
        size = destination.stat().st_size
        if size <= len(PNG_SIGNATURE) or header != PNG_SIGNATURE:
            raise RuntimeError(
                f"Captura de tela inválida em {destination} ({size} bytes)."
            )
        return size

    def open_window(
        self,
        binary,
        workspace_path,
        sandbox_dir,
        expected_title=EXPECTED_TITLE,
        screenshot_path=None,
        diagnostic_screenshot_path=None,
        timeout_s=DEFAULT_TIMEOUT_S,
    ):
        self._ensure_xvfb_alive()
        home_dir = sandbox_dir / "home"
        xdg_data_home = sandbox_dir / "xdg-data"
        logs_dir = sandbox_dir / "logs"
        home_dir.mkdir(parents=True, exist_ok=True)
        xdg_data_home.mkdir(parents=True, exist_ok=True)
        logs_dir.mkdir(parents=True, exist_ok=True)
        log_path = logs_dir / "window.log"

        existing_ids = {wid for wid, _ in self._list_windows()}
        env = build_isolated_env(self.display, home_dir, xdg_data_home)

        process = None
        log_handle = log_path.open("wb")
        try:
            started = time.perf_counter()
            try:
                process = subprocess.Popen(
                    [str(binary), str(workspace_path)],
                    stdin=subprocess.DEVNULL,
                    stdout=log_handle,
                    stderr=subprocess.STDOUT,
                    env=env,
                    start_new_session=True,
                )
            except OSError as error:
                reason = error.strerror or type(error).__name__
                raise RuntimeError(
                    f"Falha ao executar o binário da janela: {reason}"
                ) from error
            log_handle.close()
            log_handle = None

            deadline = started + timeout_s
            matched = None
            observed_titles = set()
            while time.perf_counter() < deadline:
                self._ensure_xvfb_alive()
                exit_code = process.poll()
                if exit_code is not None:
                    log_tail = read_log_tail(log_path)
                    detail = f": {log_tail}" if log_tail else ""
                    raise RuntimeError(
                        f"O binário da janela encerrou antes de abrir "
                        f"(código {exit_code}){detail}"
                    )

                for window_id, inline_title in self._list_windows():
                    if window_id in existing_ids:
                        continue
                    info = self._inspect_window(window_id, inline_title)
                    if info is None:
                        continue
                    if info["pid"] is not None and info["pid"] != process.pid:
                        continue
                    if info["title"]:
                        observed_titles.add(info["title"])
                    if info["title"] == expected_title:
                        matched = info
                        break

                if matched is not None:
                    break
                time.sleep(POLL_INTERVAL_S)

            if matched is None:
                if diagnostic_screenshot_path is not None:
                    try:
                        self._capture_png(
                            "root", diagnostic_screenshot_path, process=None
                        )
                    except RuntimeError:
                        pass
                log_tail = read_log_tail(log_path)
                seen = (
                    f" Títulos vistos: {sorted(observed_titles)!r}."
                    if observed_titles
                    else ""
                )
                detail = f" Saída: {log_tail}" if log_tail else ""
                raise RuntimeError(
                    f"Tempo limite ({timeout_s:g}s) esperando a janela "
                    f"{expected_title!r} aparecer no Xvfb.{seen}{detail}"
                )

            startup_ms = (time.perf_counter() - started) * 1000
            if process.poll() is not None:
                log_tail = read_log_tail(log_path)
                detail = f": {log_tail}" if log_tail else ""
                raise RuntimeError(
                    f"O processo da janela morreu logo após mapear "
                    f"(código {process.returncode}){detail}"
                )
            rss_kib, peak_rss_kib = read_process_rss_kib(process.pid)

            screenshot_bytes = None
            if screenshot_path is not None:
                screenshot_bytes = self._capture_png(
                    matched["window_id"], screenshot_path, process
                )
                if process.poll() is not None:
                    log_tail = read_log_tail(log_path)
                    detail = f": {log_tail}" if log_tail else ""
                    raise RuntimeError(
                        f"O processo da janela encerrou após a captura "
                        f"(código {process.returncode}){detail}"
                    )
                post_rss_kib, post_peak_kib = read_process_rss_kib(process.pid)
                rss_kib = max(rss_kib, post_rss_kib)
                peak_rss_kib = max(peak_rss_kib, post_peak_kib)

            return WindowMeasurement(
                window_id=matched["window_id"],
                title=matched["title"],
                startup_ms=startup_ms,
                rss_kib=rss_kib,
                peak_rss_kib=peak_rss_kib,
                process_alive=True,
                screenshot_bytes=screenshot_bytes,
            )
        finally:
            if log_handle is not None:
                log_handle.close()
            terminate_process(process, label="myhttp-desktop-prototype")


def read_cpu():
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            key, separator, value = line.partition(":")
            if separator and key.strip() in ("model name", "Hardware"):
                model = value.strip()
                if model:
                    return model
    except OSError:
        pass
    return platform.processor() or "desconhecido"


def read_memory_total_mib():
    try:
        for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("MemTotal:"):
                kib = int(line.split()[1])
                return round(kib / 1024, 1)
    except (OSError, ValueError, IndexError):
        pass
    try:
        pages = os.sysconf("SC_PHYS_PAGES")
        page_size = os.sysconf("SC_PAGE_SIZE")
        return round(pages * page_size / (1024 * 1024), 1)
    except (ValueError, OSError):
        return None


def read_distro():
    try:
        for line in Path("/etc/os-release").read_text(encoding="utf-8").splitlines():
            if line.startswith("PRETTY_NAME="):
                value = line.split("=", 1)[1].strip()
                return value.strip('"')
    except OSError:
        pass
    return f"{platform.system()} {platform.release()}".strip()


def command_version(executable, arguments):
    if not executable:
        return None
    try:
        result = subprocess.run(
            [str(executable), *arguments],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
    except OSError:
        return None
    if result.returncode != 0:
        return None
    return result.stdout.strip() or result.stderr.strip() or None


def parse_cargo_package_version(manifest_text):
    in_package = False
    name = None
    version = None
    for raw_line in manifest_text.splitlines():
        line = raw_line.split("#", 1)[0].strip()
        if not line:
            continue
        if line.startswith("[") and line.endswith("]"):
            in_package = line == "[package]"
            continue
        if not in_package or "=" not in line:
            continue
        key, raw_value = (part.strip() for part in line.split("=", 1))
        if len(raw_value) >= 2 and raw_value[0] == '"' and raw_value[-1] == '"':
            value = raw_value[1:-1]
            if key == "name":
                name = value
            elif key == "version":
                version = value
    if name and version:
        return f"{name} {version}"
    return name


def read_desktop_package(binary):
    """Identifica nome e versão do pacote sem executar o binário gráfico."""
    candidates = []
    for parent in binary.parents:
        candidates.append(parent / "Cargo.toml")
        candidates.append(parent / "prototypes" / "desktop" / "Cargo.toml")
    seen = set()
    for manifest in candidates:
        if manifest in seen or not manifest.is_file():
            continue
        seen.add(manifest)
        try:
            parsed = parse_cargo_package_version(
                manifest.read_text(encoding="utf-8")
            )
        except OSError:
            continue
        if parsed and parsed.split()[0] == binary.name:
            return parsed
    return binary.name


def collect_environment(binary, screen=XVFB_SCREEN):
    rustc = shutil.which("rustc")
    try:
        binary_bytes = binary.stat().st_size
    except OSError:
        binary_bytes = None
    return {
        "cpu": read_cpu(),
        "cpu_cores": os.cpu_count(),
        "memory_total_mib": read_memory_total_mib(),
        "distro": read_distro(),
        "kernel": platform.release(),
        "package": read_desktop_package(binary),
        "binary_bytes": binary_bytes,
        "rustc": command_version(rustc, ["--version"]) if rustc else None,
        "display_server": f"Xvfb ({screen})",
    }


def run_smoke_stages(
    driver,
    binary,
    evidence_dir,
    expected_title=EXPECTED_TITLE,
    timeout_s=DEFAULT_TIMEOUT_S,
):
    stages = []

    def record(stage, passed, started, details):
        stages.append(
            {
                "stage": stage,
                "result": "passed" if passed else "failed",
                "duration_ms": round((time.perf_counter() - started) * 1000, 3),
                "details": details,
            }
        )

    # 1. Workspace v2 sintético válido.
    started = time.perf_counter()
    screenshot_name = STAGE_SCREENSHOTS["workspace-v2"]
    screenshot_path = evidence_dir / screenshot_name
    with tempfile.TemporaryDirectory(prefix="myhttp-desktop-v2-") as temp_dir:
        root = Path(temp_dir)
        workspace_path = root / "desktop.json"
        write_private_json(workspace_path, make_smoke_workspace())
        before = snapshot_file(workspace_path, root)
        try:
            measured = driver.open_window(
                binary=binary,
                workspace_path=workspace_path,
                sandbox_dir=root,
                expected_title=expected_title,
                screenshot_path=screenshot_path,
                diagnostic_screenshot_path=evidence_dir / "falha-workspace-v2.png",
                timeout_s=timeout_s,
            )
            diff_error = verify_file_unchanged(workspace_path, root, before)
        except RuntimeError as error:
            record(
                "workspace-v2",
                False,
                started,
                {"error": redact(str(error))},
            )
            return False, stages

        passed = measured.process_alive and diff_error is None
        details = {
            "window_id": measured.window_id,
            "title": measured.title,
            "startup_ms": round(measured.startup_ms, 3),
            "rss_kib": measured.rss_kib,
            "peak_rss_kib": measured.peak_rss_kib,
            "process_alive": measured.process_alive,
            "screenshot": screenshot_name,
            "screenshot_bytes": measured.screenshot_bytes,
            "workspace_unchanged": diff_error is None,
        }
        if diff_error is not None:
            details["error"] = diff_error
        record("workspace-v2", passed, started, details)
        if not passed:
            return False, stages

    # 2. Arquivo ausente (mostra exemplos em memória sem criar o arquivo na abertura).
    started = time.perf_counter()
    screenshot_name = STAGE_SCREENSHOTS["missing-file"]
    screenshot_path = evidence_dir / screenshot_name
    with tempfile.TemporaryDirectory(prefix="myhttp-desktop-missing-") as temp_dir:
        root = Path(temp_dir)
        missing_path = root / "ausente" / "desktop.json"
        try:
            measured = driver.open_window(
                binary=binary,
                workspace_path=missing_path,
                sandbox_dir=root,
                expected_title=expected_title,
                screenshot_path=screenshot_path,
                diagnostic_screenshot_path=evidence_dir / "falha-arquivo-ausente.png",
                timeout_s=timeout_s,
            )
        except RuntimeError as error:
            record(
                "missing-file",
                False,
                started,
                {"error": redact(str(error))},
            )
            return False, stages

        file_created = missing_path.exists()
        passed = measured.process_alive and not file_created
        details = {
            "window_id": measured.window_id,
            "title": measured.title,
            "startup_ms": round(measured.startup_ms, 3),
            "rss_kib": measured.rss_kib,
            "peak_rss_kib": measured.peak_rss_kib,
            "process_alive": measured.process_alive,
            "screenshot": screenshot_name,
            "screenshot_bytes": measured.screenshot_bytes,
            "file_created": file_created,
        }
        if file_created:
            details["error"] = (
                "o arquivo ausente foi criado no disco sem ação de salvamento"
            )
        record("missing-file", passed, started, details)
        if not passed:
            return False, stages

    # 3. Arquivo corrompido, que não pode ser alterado.
    started = time.perf_counter()
    screenshot_name = STAGE_SCREENSHOTS["corrupted-file"]
    screenshot_path = evidence_dir / screenshot_name
    with tempfile.TemporaryDirectory(prefix="myhttp-desktop-corrupt-") as temp_dir:
        root = Path(temp_dir)
        corrupted_path = root / "corrompido.json"
        write_private_bytes(corrupted_path, CORRUPTED_BYTES)
        before = snapshot_file(corrupted_path, root)
        try:
            measured = driver.open_window(
                binary=binary,
                workspace_path=corrupted_path,
                sandbox_dir=root,
                expected_title=expected_title,
                screenshot_path=screenshot_path,
                diagnostic_screenshot_path=evidence_dir
                / "falha-arquivo-corrompido.png",
                timeout_s=timeout_s,
            )
            diff_error = verify_file_unchanged(corrupted_path, root, before)
        except RuntimeError as error:
            diff_error = verify_file_unchanged(corrupted_path, root, before)
            details = {"error": redact(str(error))}
            if diff_error is not None:
                details["corrupted_file_error"] = diff_error
            record("corrupted-file", False, started, details)
            return False, stages

        passed = measured.process_alive and diff_error is None
        details = {
            "window_id": measured.window_id,
            "title": measured.title,
            "startup_ms": round(measured.startup_ms, 3),
            "rss_kib": measured.rss_kib,
            "peak_rss_kib": measured.peak_rss_kib,
            "process_alive": measured.process_alive,
            "screenshot": screenshot_name,
            "screenshot_bytes": measured.screenshot_bytes,
            "corrupted_file_unchanged": diff_error is None,
        }
        if diff_error is not None:
            details["error"] = f"arquivo corrompido foi alterado: {diff_error}"
        record("corrupted-file", passed, started, details)
        if not passed:
            return False, stages

    return True, stages


def write_smoke_evidence(
    evidence_dir,
    success,
    stages,
    expected_title=EXPECTED_TITLE,
    top_error=None,
):
    evidence_dir.mkdir(parents=True, exist_ok=True)
    full_stages = list(stages)
    completed = {entry["stage"] for entry in full_stages}
    for stage in STAGES:
        if stage not in completed:
            full_stages.append(
                {
                    "stage": stage,
                    "result": "skipped",
                    "duration_ms": 0,
                    "details": {},
                }
            )
    document = {
        "success": success,
        "expected_title": expected_title,
        "stages": full_stages,
    }
    if top_error is not None:
        document["error"] = redact(str(top_error))
    (evidence_dir / "smoke-desktop.json").write_text(
        json.dumps(document, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )


def benchmark_desktop(
    driver,
    binary,
    sizes=DEFAULT_SIZES,
    runs=DEFAULT_RUNS,
    expected_title=EXPECTED_TITLE,
    timeout_s=DEFAULT_TIMEOUT_S,
):
    environment = collect_environment(binary)
    results = []
    with tempfile.TemporaryDirectory(prefix="myhttp-desktop-bench-") as directory:
        root = Path(directory)
        for size in sizes:
            workspace_path = root / f"workspace-{size}.json"
            write_private_json(workspace_path, make_workspace(size))
            workspace_bytes = workspace_path.stat().st_size

            startup_samples = []
            rss_samples = []
            peak_samples = []
            for run_index in range(runs):
                sandbox = root / f"run-{size}-{run_index}"
                measured = driver.open_window(
                    binary=binary,
                    workspace_path=workspace_path,
                    sandbox_dir=sandbox,
                    expected_title=expected_title,
                    screenshot_path=None,
                    diagnostic_screenshot_path=None,
                    timeout_s=timeout_s,
                )
                startup_samples.append(measured.startup_ms)
                rss_samples.append(measured.rss_kib)
                peak_samples.append(measured.peak_rss_kib)

            timing = summarize_times(startup_samples)
            rss_summary = summarize_rss(rss_samples, peak_samples)
            results.append(
                {
                    "requests": size,
                    "workspace_bytes": workspace_bytes,
                    "runs": runs,
                    "startup_ms": {
                        "samples": [round(val, 3) for val in startup_samples],
                        "p50_ms": round(timing["p50_ms"], 3),
                        "p95_ms": round(timing["p95_ms"], 3),
                    },
                    "rss_kib": {
                        "samples": rss_samples,
                        "peak_samples": peak_samples,
                        "p50_kib": round(rss_summary["p50_kib"], 3),
                        "p95_kib": round(rss_summary["p95_kib"], 3),
                        "peak": rss_summary["peak"],
                    },
                }
            )
    return {
        "environment": environment,
        "parameters": {
            "sizes_requests": list(sizes),
            "runs": runs,
            "expected_title": expected_title,
            "rss_method": "/proc/<pid>/status (VmRSS na abertura e VmHWM de pico)",
            "rss_unit": "KiB",
        },
        "results": results,
    }


def format_markdown(report):
    env = report["environment"]
    runs = report["parameters"]["runs"]
    memory = env["memory_total_mib"]
    memory_text = f"{memory:g} MiB" if memory is not None else "desconhecida"
    binary_bytes = env.get("binary_bytes")
    binary_text = (
        f" ({binary_bytes / (1024 * 1024):.2f} MiB)"
        if isinstance(binary_bytes, int)
        else ""
    )
    lines = [
        "# Referência de desempenho da janela Rust",
        "",
        "## Ambiente",
        "",
        f"- CPU: {env['cpu']} ({env['cpu_cores']} núcleos lógicos)",
        f"- Memória total: {memory_text}",
        f"- Distro: {env['distro']}",
        f"- Kernel: {env['kernel']}",
        f"- Pacote: {(env['package'] or 'desconhecido')}{binary_text}",
        f"- rustc: {env['rustc'] or 'indisponível'}",
        f"- Servidor gráfico: {env.get('display_server') or 'Xvfb'}",
        "",
        f"Repetições por tamanho de coleção: {runs}.",
        "",
        "| Requisições | Abertura p50 (ms) | Abertura p95 (ms) | RSS p50 (MiB) | RSS p95 (MiB) | Pico RSS (MiB) |",
        "| ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for entry in report["results"]:
        timing = entry["startup_ms"]
        rss = entry["rss_kib"]
        rss_p50_mib = rss["p50_kib"] / 1024
        rss_p95_mib = rss["p95_kib"] / 1024
        rss_peak_mib = rss["peak"] / 1024
        lines.append(
            f"| {entry['requests']} | "
            f"{timing['p50_ms']:.2f} | {timing['p95_ms']:.2f} | "
            f"{rss_p50_mib:.2f} | {rss_p95_mib:.2f} | {rss_peak_mib:.2f} |"
        )
    return "\n".join(lines) + "\n"


def write_output(path, content):
    if str(path) == "-":
        sys.stdout.write(content)
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def execute_suite(
    binary,
    evidence_dir,
    sizes=DEFAULT_SIZES,
    runs=DEFAULT_RUNS,
    expected_title=EXPECTED_TITLE,
    timeout_s=DEFAULT_TIMEOUT_S,
    json_path=None,
    markdown_path=None,
    driver_factory=XvfbDriver,
):
    evidence_dir.mkdir(parents=True, exist_ok=True)
    if not binary.is_file():
        message = f"Binário da janela não encontrado: {binary}"
        write_smoke_evidence(
            evidence_dir,
            False,
            [],
            expected_title=expected_title,
            top_error=message,
        )
        print(message, file=sys.stderr)
        return 1
    if not os.access(binary, os.X_OK):
        message = f"Binário da janela sem permissão de execução: {binary}"
        write_smoke_evidence(
            evidence_dir,
            False,
            [],
            expected_title=expected_title,
            top_error=message,
        )
        print(message, file=sys.stderr)
        return 1

    resolved_json = (
        evidence_dir / "benchmark-desktop.json"
        if json_path is None
        else json_path
    )
    resolved_markdown = (
        evidence_dir / "benchmark-desktop.md"
        if markdown_path is None
        else markdown_path
    )

    stages = []
    smoke_passed = False
    try:
        with driver_factory() as driver:
            smoke_passed, stages = run_smoke_stages(
                driver=driver,
                binary=binary,
                evidence_dir=evidence_dir,
                expected_title=expected_title,
                timeout_s=timeout_s,
            )
            write_smoke_evidence(
                evidence_dir,
                smoke_passed,
                stages,
                expected_title=expected_title,
            )
            if not smoke_passed:
                failed_stage = next(
                    (
                        item
                        for item in stages
                        if item["result"] == "failed"
                    ),
                    None,
                )
                if failed_stage is not None:
                    print(
                        f"Falha em {failed_stage['stage']}: "
                        f"{failed_stage['details']}",
                        file=sys.stderr,
                    )
                return 1

            report = benchmark_desktop(
                driver=driver,
                binary=binary,
                sizes=sizes,
                runs=runs,
                expected_title=expected_title,
                timeout_s=timeout_s,
            )
            write_output(
                resolved_json,
                json.dumps(report, ensure_ascii=False, indent=2) + "\n",
            )
            write_output(resolved_markdown, format_markdown(report))
    except RuntimeError as error:
        write_smoke_evidence(
            evidence_dir,
            False,
            stages,
            expected_title=expected_title,
            top_error=error,
        )
        print(f"Falha na execução da janela: {redact(str(error))}", file=sys.stderr)
        return 1

    print(
        "Smoke test e medição da janela aprovados: workspace v2, arquivo ausente, "
        f"arquivo corrompido intacto e {len(sizes)} tamanhos de coleção."
    )
    return 0


def _install_sigterm_handler():
    if threading.current_thread() is not threading.main_thread():
        return None
    previous = signal.getsignal(signal.SIGTERM)

    def _handle_sigterm(signum, frame):
        raise KeyboardInterrupt("Encerrado por SIGTERM.")

    signal.signal(signal.SIGTERM, _handle_sigterm)
    return previous


def main(argv=None, driver_factory=XvfbDriver):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "binary",
        type=Path,
        help="Caminho do binário da janela (myhttp-desktop-prototype)",
    )
    parser.add_argument(
        "evidence",
        type=Path,
        help="Diretório onde serão gravadas as evidências e capturas",
    )
    parser.add_argument(
        "--title",
        default=EXPECTED_TITLE,
        help="Título esperado da janela X11 (padrão: myhttp)",
    )
    parser.add_argument(
        "--sizes",
        type=int,
        nargs="+",
        default=list(DEFAULT_SIZES),
        help="Quantidades de requisições dos workspaces sintéticos",
    )
    parser.add_argument(
        "--runs",
        type=int,
        default=DEFAULT_RUNS,
        help="Repetições da abertura por tamanho de coleção",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT_S,
        help="Tempo limite em segundos para a janela aparecer",
    )
    parser.add_argument(
        "--json",
        dest="json_path",
        type=Path,
        help="Arquivo de saída JSON do benchmark (padrão: <evidence>/benchmark-desktop.json)",
    )
    parser.add_argument(
        "--markdown",
        dest="markdown_path",
        type=Path,
        help="Arquivo de saída Markdown do benchmark (padrão: <evidence>/benchmark-desktop.md)",
    )
    args = parser.parse_args(argv)

    if args.runs < 1:
        parser.error("--runs deve ser pelo menos 1")
    if any(size < 1 for size in args.sizes):
        parser.error("--sizes deve conter apenas valores positivos")
    if args.timeout <= 0:
        parser.error("--timeout deve ser positivo")

    previous_sigterm = _install_sigterm_handler()
    try:
        return execute_suite(
            binary=args.binary.resolve(),
            evidence_dir=args.evidence,
            sizes=tuple(args.sizes),
            runs=args.runs,
            expected_title=args.title,
            timeout_s=args.timeout,
            json_path=args.json_path,
            markdown_path=args.markdown_path,
            driver_factory=driver_factory,
        )
    finally:
        if previous_sigterm is not None:
            signal.signal(signal.SIGTERM, previous_sigterm)


if __name__ == "__main__":
    raise SystemExit(main())
