#!/usr/bin/env python3
"""Executa smoke test, fluxo de teclado e medição de desempenho da janela Rust no Xvfb."""

import argparse
from collections import namedtuple
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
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
KEYBOARD_TOOLS = ("xdotool",)
KEYBOARD_SCALES = (1, 2)
KEYBOARD_STAGES = ("janela", "busca", "requisicao", "url-digitada", "salvo", "enviando", "resposta", "corpo-salvo", "corpo-enviado")
KEYBOARD_FILTER = "status"
KEYBOARD_NEW_PATH = "/usuarios"
KEYBOARD_NEW_QUERY = "atalho=sknw"
KEYBOARD_NEW_PATH_QUERY = f"{KEYBOARD_NEW_PATH}?{KEYBOARD_NEW_QUERY}"
KEYBOARD_NEW_URL = "http://127.0.0.1:9/usuarios?atalho=sknw"
KEYBOARD_SHORTCUT_LETTERS = "sknw"
KEYBOARD_URL_TABS = 19
KEYBOARD_HTTP_TOGGLE_TABS = 2
KEYBOARD_BODY_FILTER = "corpo"
KEYBOARD_BODY_PATH = "/corpo"
KEYBOARD_BODY_PREFIX = '{"chave":'
KEYBOARD_BODY_MARKER = '"corpo-atalho"}'
KEYBOARD_BODY_SAVED = '{"chave":    "corpo-atalho"}'
KEYBOARD_BODY_TAB_TABS = 24
KEYBOARD_BODY_EDITOR_TABS = 34
# Fundo do selo de sucesso com o status 200 (SUCCESS_BG em theme.rs).
KEYBOARD_SUCCESS_BG = 0x163A33
KEYBOARD_TYPE_DELAY_MS = 20
KEYBOARD_RESPONSE_TIMEOUT_S = 15.0
KEYBOARD_RESPONSE_MIN_S = 0.9
KEYBOARD_SCREEN_TIMEOUT_S = 15.0
KEYBOARD_SAVE_TIMEOUT_S = 20.0
KEYBOARD_DIFF_THRESHOLD = 2048
KEYBOARD_CHANGE_THRESHOLD = 256
KEYBOARD_STABLE_THRESHOLD = 512
CLIPBOARD_TOOLS = ("xclip",)
IMPORT_STAGES = ("janela", "busca", "aberta", "url", "colagem", "salvo")
IMPORT_FILTER = "status"
IMPORT_OPEN_REQUEST = "Requisição 2"
IMPORT_COMMAND = (
    "curl -X PUT 'http://127.0.0.1:9/importado?origem=curl' "
    "-H 'X-Sintetico: sim' --json '{\"canal\":\"curl\"}'"
)
IMPORT_EXPECTED = {
    "method": "PUT",
    "url": "http://127.0.0.1:9/importado?origem=curl",
    "headers": "X-Sintetico: sim\nAccept: application/json",
    "body_type": "JSON",
    "body": "{\"canal\":\"curl\"}",
}
IMPORT_FIELD_NAMES = ("method", "url", "headers", "body_type", "body")
RECOVER_STAGES = ("v1-aberto", "salvo-v2", "restaurado-v1")
OPEN_STAGES = ("janela",)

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


def keyboard_new_url(port):
    return f"http://127.0.0.1:{port}{KEYBOARD_NEW_PATH_QUERY}"


def make_keyboard_workspace(base_url="http://127.0.0.1:9"):
    doc = make_smoke_workspace()
    collection = doc["collections"][0]
    first = collection["requests"][0]
    first.update({"id": "request-1", "name": "Requisição 1", "url": "{{baseUrl}}/inicial", "folder": "Pasta 0"})
    second = json.loads(json.dumps(first))
    second.update({"id": "request-2", "name": "Requisição 2", "url": "{{baseUrl}}/status?inicial=1"})
    third = json.loads(json.dumps(first))
    third.update({
        "id": "request-3", "name": "Corpo 3", "method": "POST", "url": "{{baseUrl}}/corpo",
        "body_type": "JSON", "body": "",
    })
    collection["requests"] = [first, second, third]
    doc["environments"][0]["variables"]["baseUrl"] = base_url
    return doc


def make_v1_workspace():
    return {
        "version": 1,
        "collections": [{
            "id": "legacy-collection",
            "name": "Catálogo v1",
            "variables": {"baseUrl": "http://127.0.0.1:9"},
            "requests": [{
                "id": "legacy-request",
                "name": "Requisição v1",
                "method": "GET",
                "url": "{{baseUrl}}/legado",
                "headers": "Accept: application/json",
                "params": "",
                "body_type": "Nenhum",
                "body": "",
                "auth_type": "Nenhuma",
                "auth_name": "",
                "auth_value": "",
                "folder": "",
            }],
        }],
        "environments": [{
            "id": "legacy-env",
            "name": "Local v1",
            "variables": {"baseUrl": "http://127.0.0.1:9"},
        }],
        "active_environment": "legacy-env",
    }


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


class LocalHttpServer:
    """Servidor HTTP efêmero em 127.0.0.1 para provar o envio real pelo teclado."""

    def __init__(self):
        self._requests = []
        self._condition = threading.Condition()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def _handle(self):
                length = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(length) if length else b""
                outer._record(self.command, self.path, body)
                payload = json.dumps({"ok": True, "path": self.path}, ensure_ascii=False).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

            def do_GET(self):
                self._handle()

            def do_POST(self):
                self._handle()

            def log_message(self, _format, *_args):
                return

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._httpd.daemon_threads = True
        self.port = self._httpd.server_address[1]
        self._thread = threading.Thread(
            target=self._httpd.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True
        )

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *_exc):
        self._httpd.shutdown()
        self._httpd.server_close()
        self._thread.join(timeout=5)
        return False

    def _record(self, method, path, body=b""):
        with self._condition:
            self._requests.append({"method": method, "path": path, "body": body})
            self._condition.notify_all()

    def reset(self):
        with self._condition:
            self._requests.clear()

    @property
    def requests(self):
        with self._condition:
            return [dict(item) for item in self._requests]

    def wait_for(self, path, timeout_s):
        deadline = time.monotonic() + timeout_s
        with self._condition:
            while True:
                for item in self._requests:
                    if item["path"] == path:
                        return dict(item)
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    seen = [item["path"] for item in self._requests]
                    raise RuntimeError(
                        f"O servidor HTTP local não recebeu {path!r} em {timeout_s:g}s "
                        f"(caminhos recebidos: {seen!r})."
                    )
                self._condition.wait(remaining)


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


def xwd_pixel_offset(xwd_bytes):
    if len(xwd_bytes) < 100:
        return None
    fields = struct.unpack(">25I", xwd_bytes[:100])
    header_size, version, ncolors = fields[0], fields[1], fields[19]
    offset = header_size + ncolors * 12
    if version != 7 or header_size < 100 or offset >= len(xwd_bytes):
        return None
    return offset


def xwd_diff_bytes(first, second):
    """Estimativa da diferença entre dois XWD, amostrando os pixels."""
    if first == second:
        return 0
    if not first or not second:
        return max(len(first or b""), len(second or b""))
    if len(first) != len(second):
        return abs(len(first) - len(second))
    offset_first, offset_second = xwd_pixel_offset(first), xwd_pixel_offset(second)
    if offset_first is None or offset_second is None or offset_first != offset_second:
        pixels_first, pixels_second = first, second
    else:
        pixels_first = memoryview(first)[offset_first:]
        pixels_second = memoryview(second)[offset_second:]
    if pixels_first == pixels_second:
        return 0
    size = min(len(pixels_first), len(pixels_second))
    step = max(8, (size + 131071) // 131072)
    differences = sum(
        1 for index in range(0, size, step) if pixels_first[index] != pixels_second[index]
    )
    return differences * step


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


def _xwd_component(value, mask):
    if not mask:
        return 0
    shift = (mask & -mask).bit_length() - 1
    maximum = mask >> shift
    return ((value * maximum + 127) // 255) << shift


def xwd_color_count(xwd_bytes, rgb):
    """Conta pixels de uma cor RGB (0xRRGGBB) em um quadro XWD TrueColor."""
    if len(xwd_bytes) < 100:
        raise RuntimeError("Quadro XWD truncado: não foi possível ler as cores.")
    fields = struct.unpack(">25I", xwd_bytes[:100])
    header_size, version, pixmap_format, _depth, width, height = fields[:6]
    byte_order, bpp, stride = fields[7], fields[11], fields[12]
    visual_class, red_mask, green_mask, blue_mask = fields[13:17]
    ncolors = fields[19]
    if version != 7 or header_size < 100:
        raise RuntimeError("Cabeçalho XWD inválido ao procurar o selo de sucesso.")
    if pixmap_format != 2 or visual_class not in (4, 5) or bpp not in (24, 32):
        raise RuntimeError(
            "Formato XWD sem suporte para conferir a cor do selo de sucesso "
            f"(formato {pixmap_format}, classe {visual_class}, {bpp} bits)."
        )
    bytes_per_pixel = bpp // 8
    if stride == 0:
        stride = width * bytes_per_pixel
    if width == 0 or height == 0 or stride < width * bytes_per_pixel:
        raise RuntimeError("Quadro XWD sem dimensões válidas para conferir o selo de sucesso.")
    data_offset = header_size + ncolors * 12
    if data_offset >= len(xwd_bytes):
        raise RuntimeError("Quadro XWD sem pixels para conferir o selo de sucesso.")
    target = (
        _xwd_component((rgb >> 16) & 0xFF, red_mask)
        | _xwd_component((rgb >> 8) & 0xFF, green_mask)
        | _xwd_component(rgb & 0xFF, blue_mask)
    )
    combined_mask = red_mask | green_mask | blue_mask
    endian = "little" if byte_order == 0 else "big"
    pixels = memoryview(xwd_bytes)[data_offset:]
    row_bytes = width * bytes_per_pixel
    count = 0
    for y in range(height):
        row = pixels[y * stride : y * stride + row_bytes]
        for offset in range(0, row_bytes, bytes_per_pixel):
            value = int.from_bytes(row[offset : offset + bytes_per_pixel], endian)
            if value & combined_mask == target:
                count += 1
    return count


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
        self._clipboard_processes = []

    def __enter__(self):
        self._temp_dir = tempfile.TemporaryDirectory(prefix="myhttp-xvfb-")
        self._log_path = Path(self._temp_dir.name) / "xvfb.log"
        read_fd, write_fd = os.pipe()
        try:
            with self._log_path.open("wb") as log_handle:
                self._process = subprocess.Popen(
                    [
                        # Sem -noreset, o Xvfb reinicia ao último cliente sair e a janela pode
                        # conectar no meio do reset e falhar com "Unknown connection error".
                        self.tools["xvfb"], "-displayfd", str(write_fd), "-screen", "0", XVFB_SCREEN,
                        "-nolisten", "tcp", "-noreset", "-ac", "+extension", "RANDR",
                        "+extension", "RENDER", "+extension", "GLX",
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
            for process in self._clipboard_processes:
                terminate_process(process, label="xclip")
        finally:
            self._clipboard_processes.clear()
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

    def require_keyboard(self):
        missing = [cmd for cmd in KEYBOARD_TOOLS if not self.tools.get(cmd.lower())]
        if missing:
            resolved = {cmd.lower(): shutil.which(cmd) for cmd in missing}
            still_missing = [cmd for cmd in missing if not resolved[cmd.lower()]]
            if still_missing:
                raise RuntimeError(f"Ferramentas gráficas ausentes para o modo teclado: {', '.join(still_missing)}.")
            self.tools.update(resolved)
        return self.tools["xdotool"]

    def require_clipboard(self):
        missing = [cmd for cmd in CLIPBOARD_TOOLS if not self.tools.get(cmd.lower())]
        if missing:
            resolved = {cmd.lower(): shutil.which(cmd) for cmd in missing}
            still_missing = [cmd for cmd in missing if not resolved[cmd.lower()]]
            if still_missing:
                raise RuntimeError(f"Ferramentas gráficas ausentes para colar texto: {', '.join(still_missing)}.")
            self.tools.update(resolved)
        return self.tools["xclip"]

    def set_clipboard(self, text):
        xclip = self.require_clipboard()
        env = {k: v for k, v in os.environ.items() if k != "XAUTHORITY"}
        env["DISPLAY"] = self.display
        try:
            process = subprocess.Popen(
                [xclip, "-selection", "clipboard", "-quiet", "-loops", "1"],
                stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                env=env, start_new_session=True,
            )
        except OSError as error:
            raise RuntimeError(f"Falha ao executar xclip: {error}") from error
        self._clipboard_processes.append(process)
        try:
            process.stdin.write(text.encode("utf-8"))
            process.stdin.close()
        except OSError as error:
            terminate_process(process, label="xclip")
            raise RuntimeError(f"Falha ao enviar texto ao xclip: {error}") from error
        time.sleep(0.1)
        code = process.poll()
        if code is not None and code != 0:
            detail = (process.stderr.read().decode("utf-8", "replace") if process.stderr else "").strip()
            suffix = f" {detail}" if detail else ""
            raise RuntimeError(f"xclip falhou (código {code}).{suffix}")
        return process

    def _run_xdotool(self, args, timeout=10):
        xdotool = self.require_keyboard()
        res = self._run_x11([xdotool, *args], timeout=timeout)
        label = " ".join(args)
        if res is None:
            raise RuntimeError(f"Falha ou tempo limite ao executar xdotool {label}.")
        if res.returncode != 0:
            detail = (res.stderr or res.stdout or "").strip()
            suffix = f" {detail}" if detail else ""
            raise RuntimeError(f"xdotool {label} falhou (código {res.returncode}).{suffix}")
        return res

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

    @contextmanager
    def open_session(
        self, binary, workspace_path, sandbox_dir,
        scale=1, timeout_s=DEFAULT_TIMEOUT_S, diagnostic_screenshot_path=None,
    ):
        self._ensure_xvfb_alive()
        home_dir, xdg_dir, logs_dir = sandbox_dir / "home", sandbox_dir / "xdg-data", sandbox_dir / "logs"
        for folder in (home_dir, xdg_dir, logs_dir):
            folder.mkdir(parents=True, exist_ok=True)
        log_path = logs_dir / "window.log"
        existing_ids = {wid for wid, _ in self._list_windows()}
        env = {k: v for k, v in os.environ.items() if k not in ("WAYLAND_DISPLAY", "XAUTHORITY")}
        env.update({
            "DISPLAY": self.display, "HOME": str(home_dir), "XDG_DATA_HOME": str(xdg_dir),
            "GPUI_X11_SCALE_FACTOR": f"{scale:g}", "NO_PROXY": "127.0.0.1,localhost",
        })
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
            session = WindowSession(self, process, matched["window_id"], matched["title"], startup_ms, frame_xwd, log_path)
            yield session
        finally:
            terminate_process(process, label=binary.name)

    def open_window(
        self, binary, workspace_path, sandbox_dir,
        screenshot_path=None, diagnostic_screenshot_path=None, timeout_s=DEFAULT_TIMEOUT_S, scale=1,
    ):
        with self.open_session(
            binary, workspace_path, sandbox_dir, scale=scale, timeout_s=timeout_s,
            diagnostic_screenshot_path=diagnostic_screenshot_path,
        ) as session:
            return session.measurement(screenshot_path)

    def open_keyboard_session(self, binary, workspace_path, sandbox_dir, scale=1, timeout_s=DEFAULT_TIMEOUT_S):
        return self.open_session(binary, workspace_path, sandbox_dir, scale=scale, timeout_s=timeout_s)


class WindowSession:
    """Janela aberta com processo vivo para interação pelo teclado."""

    def __init__(self, driver, process, window_id, title, startup_ms, frame_xwd, log_path):
        self.driver = driver
        self.process = process
        self.window_id = window_id
        self.title = title
        self.startup_ms = startup_ms
        self._frame_xwd = frame_xwd
        self._log_path = log_path

    def check_alive(self, phase):
        if self.process.poll() is not None:
            raise RuntimeError(
                f"O processo encerrou ao {phase} (código {self.process.returncode}).{_log_detail(self._log_path)}"
            )

    def capture_xwd(self):
        self.driver._ensure_xvfb_alive()
        return self.driver._dump_xwd(self.window_id)

    def screenshot(self, destination):
        xwd_bytes, error = self.capture_xwd()
        if not xwd_bytes:
            raise RuntimeError(f"Falha ao capturar a janela: {error or 'xwd sem saída'}.")
        return self.driver._save_png(xwd_bytes, destination)

    def measurement(self, screenshot_path=None):
        self.check_alive("desenhar")
        rss_kib, peak_rss_kib = read_process_rss_kib(self.process.pid)
        shot_bytes = self.driver._save_png(self._frame_xwd, screenshot_path) if screenshot_path is not None else None
        if screenshot_path is not None:
            self.check_alive("capturar")
        return WindowMeasurement(self.window_id, self.title, self.startup_ms, rss_kib, peak_rss_kib, shot_bytes)

    def focus_window(self):
        self.driver._run_xdotool(["windowfocus", "--sync", self.window_id])

    def press(self, keystroke, pause_s=0.0):
        self.driver._run_xdotool(["key", keystroke])
        if pause_s:
            time.sleep(pause_s)

    def type_text(self, text, delay_ms=KEYBOARD_TYPE_DELAY_MS, pause_s=0.0):
        self.driver._run_xdotool(["type", "--delay", str(delay_ms), text])
        if pause_s:
            time.sleep(pause_s)

    def pause(self, seconds):
        time.sleep(seconds)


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


def keyboard_screenshot_name(scale, stage):
    return f"teclado-{int(round(scale * 100))}-{stage}.png"


def wait_for_screen_stable(session, timeout_s=KEYBOARD_SCREEN_TIMEOUT_S):
    started = time.perf_counter()
    previous = None
    last_diff = None
    while time.perf_counter() - started < timeout_s:
        session.check_alive("estabilizar a tela")
        frame, _error = session.capture_xwd()
        if frame:
            if previous is not None:
                last_diff = xwd_diff_bytes(previous, frame)
                if last_diff <= KEYBOARD_STABLE_THRESHOLD:
                    return frame, last_diff
            previous = frame
        time.sleep(POLL_INTERVAL_S)
    detail = f" (última diferença: {last_diff})" if last_diff is not None else ""
    raise RuntimeError(f"Tempo limite ({timeout_s:g}s) esperando a tela estabilizar{detail}.")


def wait_for_screen_change(
    session, baseline_xwd, timeout_s=KEYBOARD_SCREEN_TIMEOUT_S,
    min_diff=KEYBOARD_CHANGE_THRESHOLD, label="mudança na tela",
):
    started = time.perf_counter()
    previous = None
    last_diff = None
    while time.perf_counter() - started < timeout_s:
        session.check_alive(f"aguardar {label}")
        frame, _error = session.capture_xwd()
        if frame:
            diff = xwd_diff_bytes(baseline_xwd, frame)
            last_diff = diff
            if diff >= min_diff:
                stable_diff = xwd_diff_bytes(previous, frame) if previous is not None else None
                if stable_diff is not None and stable_diff <= KEYBOARD_STABLE_THRESHOLD:
                    return frame, diff
                previous = frame
        time.sleep(POLL_INTERVAL_S)
    detail = f" (diferença observada: {last_diff})" if last_diff is not None else ""
    raise RuntimeError(f"Tempo limite ({timeout_s:g}s) esperando {label}{detail}.")


def wait_for_response(session, baseline_xwd, timeout_s=KEYBOARD_RESPONSE_TIMEOUT_S):
    started = time.perf_counter()
    previous = None
    last_diff = None
    while time.perf_counter() - started < timeout_s:
        session.check_alive("aguardar resposta")
        frame, error = session.capture_xwd()
        if frame:
            diff = xwd_diff_bytes(baseline_xwd, frame)
            last_diff = diff
            stable_diff = xwd_diff_bytes(previous, frame) if previous is not None else None
            elapsed = time.perf_counter() - started
            if (
                diff >= KEYBOARD_DIFF_THRESHOLD
                and elapsed >= KEYBOARD_RESPONSE_MIN_S
                and stable_diff is not None
                and stable_diff <= KEYBOARD_STABLE_THRESHOLD
            ):
                return frame, diff
            previous = frame
        time.sleep(POLL_INTERVAL_S)
    detail = f" (diferença observada: {last_diff})" if last_diff is not None else ""
    raise RuntimeError(f"Tempo limite ({timeout_s:g}s) esperando a resposta aparecer na janela{detail}.")


def run_keyboard(driver, binary, evidence_dir, timeout_s=DEFAULT_TIMEOUT_S):
    evidence_dir.mkdir(parents=True, exist_ok=True)
    require = getattr(driver, "require_keyboard", None)
    if callable(require):
        require()
    results = []
    with LocalHttpServer() as server:
        new_url = keyboard_new_url(server.port)
        for scale in KEYBOARD_SCALES:
            percent = int(round(scale * 100))
            server.reset()
            entry = {
                "scale": scale, "percent": percent, "result": "failed",
                "stages": [], "new_url": new_url,
            }
            started = time.perf_counter()
            try:
                with tempfile.TemporaryDirectory(prefix=f"myhttp-teclado-{percent}-") as temp_dir:
                    root = Path(temp_dir)
                    ws_path = root / "desktop.json"
                    write_private_json(ws_path, make_keyboard_workspace(f"http://127.0.0.1:{server.port}"))
                    initial_bytes = ws_path.read_bytes()
                    initial_first = json.loads(initial_bytes.decode("utf-8"))["collections"][0]["requests"][0]
                    with driver.open_keyboard_session(binary, ws_path, root, scale=scale, timeout_s=timeout_s) as session:
                        entry["window_id"] = session.window_id
                        entry["title"] = session.title

                        def stage(name, action):
                            stage_started = time.perf_counter()
                            try:
                                extra = action() or {}
                                wait_for_screen_stable(session)
                                shot = evidence_dir / keyboard_screenshot_name(scale, name)
                                shot_bytes = session.screenshot(shot)
                                session.check_alive(f"capturar a etapa {name}")
                            except RuntimeError as error:
                                details = {"error": redact(str(error))}
                                try:
                                    session.screenshot(evidence_dir / f"falha-{keyboard_screenshot_name(scale, name)}")
                                except RuntimeError:
                                    pass
                                entry["stages"].append({
                                    "stage": name, "result": "failed",
                                    "duration_ms": round((time.perf_counter() - stage_started) * 1000, 3),
                                    "details": details,
                                })
                                raise
                            entry["stages"].append({
                                "stage": name, "result": "passed",
                                "duration_ms": round((time.perf_counter() - stage_started) * 1000, 3),
                                "details": {
                                    "screenshot": shot.name, "screenshot_bytes": shot_bytes, **extra,
                                },
                            })

                        def open_window_stage():
                            session.focus_window()
                            wait_for_screen_stable(session)
                            return {}

                        stage("janela", open_window_stage)

                        def search_stage():
                            session.press("ctrl+k")
                            focused_frame, _ = wait_for_screen_stable(session)
                            session.type_text(KEYBOARD_FILTER)
                            _, diff = wait_for_screen_change(
                                session, focused_frame, label="texto da busca"
                            )
                            return {"filter": KEYBOARD_FILTER, "search_frame_diff_bytes": diff}

                        stage("busca", search_stage)

                        def request_stage():
                            before_frame, _ = wait_for_screen_stable(session)
                            session.press("Return")
                            _, diff = wait_for_screen_change(
                                session, before_frame, label="abertura da segunda requisição"
                            )
                            return {"request": "Requisição 2", "open_frame_diff_bytes": diff}

                        stage("requisicao", request_stage)

                        def url_stage():
                            for _ in range(KEYBOARD_HTTP_TOGGLE_TABS):
                                session.press("Tab")
                            before_toggle, _ = wait_for_screen_stable(session)
                            session.press("space")
                            _, toggle_diff = wait_for_screen_change(
                                session, before_toggle, label="modo HTTP real pelo teclado"
                            )
                            for _ in range(KEYBOARD_URL_TABS - KEYBOARD_HTTP_TOGGLE_TABS):
                                session.press("Tab")
                            url_before, _ = wait_for_screen_stable(session)
                            session.press("ctrl+a")
                            session.type_text(new_url)
                            try:
                                _, url_diff = wait_for_screen_change(
                                    session, url_before, label="URL digitada"
                                )
                            except RuntimeError as error:
                                raise RuntimeError(
                                    f"{error} Causa provável: a contagem de {KEYBOARD_URL_TABS} "
                                    "Tabs deixou o foco fora da URL."
                                ) from error
                            # No layout estreito de 200%, o Tab passa pela busca e abre a barra
                            # lateral; Esc a fecha para a captura mostrar o texto digitado na URL.
                            session.press("Escape")
                            wait_for_screen_stable(session)
                            if ws_path.read_bytes() != initial_bytes:
                                raise RuntimeError(
                                    "O arquivo do workspace mudou antes do Ctrl+S: "
                                    "o texto digitado disparou um atalho."
                                )
                            return {
                                "url": new_url,
                                "shortcut_letters": KEYBOARD_SHORTCUT_LETTERS,
                                "workspace_unchanged_before_save": True,
                                "http_mode_toggle_diff_bytes": toggle_diff,
                                "url_tabs": KEYBOARD_URL_TABS,
                                "url_frame_diff_bytes": url_diff,
                            }

                        stage("url-digitada", url_stage)

                        def save_stage():
                            before_save, _ = wait_for_screen_stable(session)
                            deadline = time.perf_counter() + KEYBOARD_SAVE_TIMEOUT_S
                            session.press("ctrl+s")
                            remaining = max(deadline - time.perf_counter(), 0.0)
                            wait_for_screen_change(
                                session, before_save, timeout_s=remaining, label="salvamento"
                            )
                            last_url = None
                            while time.perf_counter() < deadline:
                                try:
                                    document = json.loads(ws_path.read_text(encoding="utf-8"))
                                    requests = document["collections"][0]["requests"]
                                    if requests[0] != initial_first:
                                        raise RuntimeError(
                                            "A primeira requisição mudou ao salvar; só a segunda deveria receber a URL nova."
                                        )
                                    last_url = requests[1]["url"]
                                except (OSError, ValueError, KeyError, IndexError, TypeError):
                                    last_url = None
                                if last_url == new_url:
                                    return {
                                        "saved_url": last_url,
                                        "workspace_contains_new_url": True,
                                        "first_request_unchanged": True,
                                    }
                                time.sleep(POLL_INTERVAL_S)
                            raise RuntimeError(
                                f"O arquivo do workspace não recebeu a URL nova após Ctrl+S "
                                f"(URL encontrada: {last_url!r})."
                            )

                        stage("salvo", save_stage)

                        response_baseline = None

                        def send_stage():
                            nonlocal response_baseline
                            baseline, error = session.capture_xwd()
                            if not baseline:
                                raise RuntimeError(f"Falha ao capturar a janela antes do envio: {error or 'xwd sem saída'}.")
                            response_baseline = baseline
                            session.press("ctrl+Return")
                            received = server.wait_for(
                                KEYBOARD_NEW_PATH_QUERY, KEYBOARD_RESPONSE_TIMEOUT_S
                            )
                            return {
                                "sent": True,
                                "server_received_path": received["path"],
                                "server_method": received["method"],
                            }

                        stage("enviando", send_stage)

                        def response_stage():
                            frame, diff = wait_for_response(
                                session, response_baseline, KEYBOARD_RESPONSE_TIMEOUT_S
                            )
                            before = xwd_color_count(response_baseline, KEYBOARD_SUCCESS_BG)
                            if before != 0:
                                raise RuntimeError(
                                    "O sinal de sucesso no fundo do selo 200 "
                                    f"(0x{KEYBOARD_SUCCESS_BG:06x}) já estava presente antes do envio "
                                    f"({before} pixels); ele precisa faltar no quadro anterior."
                                )
                            after = xwd_color_count(frame, KEYBOARD_SUCCESS_BG)
                            if after == 0:
                                raise RuntimeError(
                                    "A tela mudou, mas a resposta final não exibe o fundo de sucesso "
                                    f"do selo 200 (0x{KEYBOARD_SUCCESS_BG:06x}); um painel de erro "
                                    "também muda a tela e não é aceito."
                                )
                            return {
                                "response_observed": True,
                                "response_frame_diff_bytes": diff,
                                "success_bg_pixels": after,
                                "success_bg_absent_before_send": True,
                            }

                        stage("resposta", response_stage)

                        saved_body = None

                        def body_save_stage():
                            nonlocal saved_body
                            session.press("ctrl+k")
                            before_filter, _ = wait_for_screen_stable(session)
                            session.type_text(KEYBOARD_BODY_FILTER)
                            _, filter_diff = wait_for_screen_change(
                                session, before_filter, label="filtro do corpo"
                            )
                            before_open, _ = wait_for_screen_stable(session)
                            session.press("Return")
                            _, open_diff = wait_for_screen_change(
                                session, before_open, label="abertura da requisição com corpo"
                            )
                            for _ in range(KEYBOARD_BODY_TAB_TABS):
                                session.press("Tab")
                            before_body, _ = wait_for_screen_stable(session)
                            session.press("Return")
                            try:
                                _, body_diff = wait_for_screen_change(
                                    session, before_body, label="aba Corpo pelo teclado"
                                )
                            except RuntimeError as error:
                                raise RuntimeError(
                                    f"{error} Causa provável: a contagem de "
                                    f"{KEYBOARD_BODY_TAB_TABS} Tabs deixou o foco fora da aba Corpo."
                                ) from error
                            for _ in range(KEYBOARD_BODY_EDITOR_TABS):
                                session.press("Tab")
                            wait_for_screen_stable(session)
                            session.type_text(KEYBOARD_BODY_PREFIX)
                            session.press("Tab")
                            session.type_text(KEYBOARD_BODY_MARKER)
                            deadline = time.perf_counter() + KEYBOARD_SAVE_TIMEOUT_S
                            session.press("ctrl+s")
                            last_body = None
                            while time.perf_counter() < deadline:
                                try:
                                    document = json.loads(ws_path.read_text(encoding="utf-8"))
                                    request = document["collections"][0]["requests"][2]
                                    last_body = request["body"]
                                    if request.get("body_type") == "JSON":
                                        if last_body == KEYBOARD_BODY_SAVED:
                                            saved_body = last_body
                                            return {
                                                "request": "Corpo 3",
                                                "body_saved": True,
                                                "body_indented": True,
                                                "saved_body": last_body,
                                                "body_filter": KEYBOARD_BODY_FILTER,
                                                "body_tab_tabs": KEYBOARD_BODY_TAB_TABS,
                                                "body_editor_tabs": KEYBOARD_BODY_EDITOR_TABS,
                                                "body_filter_diff_bytes": filter_diff,
                                                "body_open_diff_bytes": open_diff,
                                                "body_tab_diff_bytes": body_diff,
                                            }
                                        if last_body:
                                            raise RuntimeError(
                                                "O corpo salvo não tem a indentação e a marca digitadas "
                                                "com Tab no editor: "
                                                f"encontrado {last_body!r}, esperado {KEYBOARD_BODY_SAVED!r}."
                                            )
                                except (OSError, ValueError, KeyError, IndexError, TypeError):
                                    last_body = None
                                time.sleep(POLL_INTERVAL_S)
                            raise RuntimeError(
                                "O arquivo do workspace não recebeu o corpo indentado com a marca "
                                f"após Ctrl+S (corpo encontrado: {last_body!r})."
                            )

                        stage("corpo-salvo", body_save_stage)

                        def body_send_stage():
                            document = json.loads(ws_path.read_text(encoding="utf-8"))
                            file_body = document["collections"][0]["requests"][2]["body"]
                            if file_body != saved_body:
                                raise RuntimeError(
                                    "O corpo salvo no arquivo mudou antes do envio: "
                                    f"encontrado {file_body!r}, salvo {saved_body!r}."
                                )
                            baseline, error = session.capture_xwd()
                            if not baseline:
                                raise RuntimeError(
                                    f"Falha ao capturar a janela antes do envio do corpo: "
                                    f"{error or 'xwd sem saída'}."
                                )
                            session.press("ctrl+Return")
                            received = server.wait_for(
                                KEYBOARD_BODY_PATH, KEYBOARD_RESPONSE_TIMEOUT_S
                            )
                            expected = file_body.encode("utf-8")
                            if received["method"] != "POST":
                                raise RuntimeError(
                                    "O servidor local recebeu o corpo com método "
                                    f"{received['method']!r} em vez de POST."
                                )
                            if received["body"] != expected:
                                raise RuntimeError(
                                    "O servidor local recebeu o corpo diferente do salvo, "
                                    f"sem a quebra de linha exata: recebido {received['body']!r}, "
                                    f"salvo {expected!r}."
                                )
                            wait_for_response(session, baseline, KEYBOARD_RESPONSE_TIMEOUT_S)
                            return {
                                "sent": True,
                                "server_received_path": received["path"],
                                "server_method": received["method"],
                                "server_body": received["body"].decode("utf-8"),
                                "server_body_matches_saved": True,
                                "body_has_no_extra_newline": not received["body"].endswith(b"\n"),
                            }

                        stage("corpo-enviado", body_send_stage)
                    entry["result"] = "passed"
            except RuntimeError as error:
                entry["result"] = "failed"
                entry["error"] = redact(str(error))
            finally:
                entry["duration_ms"] = round((time.perf_counter() - started) * 1000, 3)
                results.append(entry)
            if entry["result"] != "passed":
                break
    return all(item["result"] == "passed" for item in results), results


def write_keyboard_evidence(evidence_dir, success, results, top_error=None):
    evidence_dir.mkdir(parents=True, exist_ok=True)
    by_scale = {entry["scale"]: entry for entry in results}
    scales = []
    for scale in KEYBOARD_SCALES:
        percent = int(round(scale * 100))
        entry = by_scale.get(scale, {"scale": scale, "percent": percent, "result": "skipped", "stages": []})
        done = {item["stage"]: item for item in entry.get("stages", [])}
        stages = [
            done.get(
                stage,
                {"stage": stage, "result": "skipped", "duration_ms": 0, "details": {}},
            )
            for stage in KEYBOARD_STAGES
        ]
        full = {
            "scale": scale, "percent": percent, "result": entry.get("result", "skipped"),
            "duration_ms": entry.get("duration_ms", 0), "stages": stages,
        }
        for key in ("window_id", "title", "error"):
            if key in entry:
                full[key] = entry[key]
        scales.append(full)
    doc = {
        "success": success, "expected_title": EXPECTED_TITLE,
        "new_url": next((item["new_url"] for item in results if item.get("new_url")), KEYBOARD_NEW_URL),
        "shortcut_letters": KEYBOARD_SHORTCUT_LETTERS,
        "scales": scales,
    }
    if top_error is not None:
        doc["error"] = redact(str(top_error))
    bench.write_output(evidence_dir / "teclado-desktop.json", json.dumps(doc, ensure_ascii=False, indent=2) + "\n")


def _write_stage_evidence(evidence_dir, filename, success, stages, expected_stages, top_error=None, extra=None):
    evidence_dir.mkdir(parents=True, exist_ok=True)
    done = {entry["stage"]: entry for entry in stages}
    full = [
        done.get(stage, {"stage": stage, "result": "skipped", "duration_ms": 0, "details": {}})
        for stage in expected_stages
    ]
    doc = {"success": success, **(extra or {}), "stages": full}
    if top_error is not None:
        doc["error"] = redact(str(top_error))
    bench.write_output(evidence_dir / filename, json.dumps(doc, ensure_ascii=False, indent=2) + "\n")


def write_import_evidence(evidence_dir, success, stages, top_error=None):
    _write_stage_evidence(
        evidence_dir, "importar-desktop.json", success, stages, IMPORT_STAGES, top_error,
        extra={"command": IMPORT_COMMAND, "expected": IMPORT_EXPECTED},
    )


def write_recover_evidence(evidence_dir, success, stages, top_error=None):
    _write_stage_evidence(evidence_dir, "recuperar-desktop.json", success, stages, RECOVER_STAGES, top_error)


def write_open_evidence(evidence_dir, success, stages, top_error=None):
    _write_stage_evidence(evidence_dir, "abertura-desktop.json", success, stages, OPEN_STAGES, top_error)


def capture_stage(session, evidence_dir, stages, prefix, name, action):
    started = time.perf_counter()
    try:
        extra = action() or {}
        wait_for_screen_stable(session)
        shot = evidence_dir / f"{prefix}-{name}.png"
        shot_bytes = session.screenshot(shot)
        session.check_alive(f"capturar a etapa {name}")
    except RuntimeError as error:
        details = {"error": redact(str(error))}
        try:
            session.screenshot(evidence_dir / f"falha-{prefix}-{name}.png")
        except RuntimeError:
            pass
        stages.append({
            "stage": name, "result": "failed",
            "duration_ms": round((time.perf_counter() - started) * 1000, 3),
            "details": details,
        })
        raise
    stages.append({
        "stage": name, "result": "passed",
        "duration_ms": round((time.perf_counter() - started) * 1000, 3),
        "details": {"screenshot": shot.name, "screenshot_bytes": shot_bytes, **extra},
    })


def _workspace_requests(document):
    return [
        request
        for collection in document.get("collections", [])
        if isinstance(collection, dict)
        for request in collection.get("requests", [])
        if isinstance(request, dict)
    ]


def _verify_import_workspace(original_document, document):
    original_requests = _workspace_requests(original_document)
    saved_requests = _workspace_requests(document)
    saved_by_id = {request.get("id"): request for request in saved_requests}
    for request in original_requests:
        request_id = request.get("id")
        if saved_by_id.get(request_id) != request:
            raise RuntimeError(
                f"A importação alterou ou removeu a requisição original {request_id!r} "
                "do desktop.json."
            )
    added = len(saved_requests) - len(original_requests)
    if added != 1:
        raise RuntimeError(
            "A importação deveria acrescentar exatamente uma requisição nova ao "
            f"desktop.json, mas acrescentou {added} "
            f"({len(saved_requests)} requisições no total)."
        )


def _verify_v1_preserved(original_document, document):
    saved_collections = {
        collection.get("id"): collection
        for collection in document.get("collections", [])
        if isinstance(collection, dict)
    }
    for collection in original_document.get("collections", []):
        collection_id = collection.get("id")
        saved_collection = saved_collections.get(collection_id)
        if saved_collection is None:
            raise RuntimeError(
                f"A coleção {collection_id!r} do workspace v1 não está no v2 salvo."
            )
        without_requests = {
            key: value for key, value in collection.items() if key != "requests"
        }
        saved_without_requests = {
            key: value for key, value in saved_collection.items() if key != "requests"
        }
        if saved_without_requests != without_requests:
            raise RuntimeError(
                f"A coleção {collection_id!r} do workspace v1 mudou no v2 salvo."
            )
        saved_requests = {
            request.get("id"): request
            for request in saved_collection.get("requests", [])
            if isinstance(request, dict)
        }
        for request in collection.get("requests", []):
            request_id = request.get("id")
            if saved_requests.get(request_id) != request:
                raise RuntimeError(
                    f"A requisição {request_id!r} do workspace v1 não está intacta no v2 salvo."
                )
    saved_environments = {
        environment.get("id"): environment
        for environment in document.get("environments", [])
        if isinstance(environment, dict)
    }
    for environment in original_document.get("environments", []):
        environment_id = environment.get("id")
        if saved_environments.get(environment_id) != environment:
            raise RuntimeError(
                f"O ambiente {environment_id!r} do workspace v1 não está intacto no v2 salvo."
            )
    if document.get("active_environment") != original_document.get("active_environment"):
        raise RuntimeError("O ambiente ativo do workspace v1 mudou no v2 salvo.")


def _press_ctrl_s_and_verify_loaded(
    session, workspace_path, before, expected_requests, timeout_s=None
):
    """Pressiona Ctrl+S e exige que a cópia seja regravada com as requisições originais."""
    timeout_s = KEYBOARD_SAVE_TIMEOUT_S if timeout_s is None else timeout_s
    session.focus_window()
    session.press("ctrl+s")
    deadline = time.perf_counter() + timeout_s
    last = None
    while time.perf_counter() < deadline:
        session.check_alive("salvar a cópia do workspace")
        try:
            meta = workspace_path.lstat()
            content = workspace_path.read_bytes()
            rewritten = (
                meta.st_ino != before[2]
                or meta.st_mtime_ns != before[3]
                or content != before[0]
            )
            if rewritten:
                if expected_requests is None:
                    raise RuntimeError(
                        "Ctrl+S regravou a cópia de um workspace original sem JSON válido."
                    )
                try:
                    document = json.loads(content.decode("utf-8"))
                except (UnicodeDecodeError, ValueError) as error:
                    raise RuntimeError(
                        f"Ctrl+S regravou a cópia do workspace com JSON inválido: {error}."
                    ) from error
                saved_by_id = {
                    request.get("id"): request
                    for request in _workspace_requests(document)
                }
                missing = [
                    request.get("id")
                    for request in expected_requests
                    if saved_by_id.get(request.get("id")) != request
                ]
                if missing:
                    raise RuntimeError(
                        "A janela carregou o workspace incompleto: após Ctrl+S a cópia "
                        f"perdeu ou alterou as requisições originais {missing!r}."
                    )
                return {
                    "workspace_rewritten": True,
                    "original_requests_preserved": True,
                }
            last = "arquivo ainda sem alteração"
        except OSError as error:
            last = str(error)
        time.sleep(POLL_INTERVAL_S)
    raise RuntimeError(
        "O workspace não foi carregado pela janela: Ctrl+S não regravou a cópia em "
        f"{timeout_s:g}s (último estado: {last!r})."
    )


def run_import(driver, binary, evidence_dir, timeout_s=DEFAULT_TIMEOUT_S):
    evidence_dir.mkdir(parents=True, exist_ok=True)
    require = getattr(driver, "require_keyboard", None)
    if callable(require):
        require()
    require = getattr(driver, "require_clipboard", None)
    if callable(require):
        require()
    stages = []
    try:
        with tempfile.TemporaryDirectory(prefix="myhttp-importar-") as temp_dir:
            root = Path(temp_dir)
            ws_path = root / "desktop.json"
            original_document = make_keyboard_workspace()
            write_private_json(ws_path, original_document)
            with driver.open_keyboard_session(binary, ws_path, root, scale=1, timeout_s=timeout_s) as session:
                def window_stage():
                    session.focus_window()
                    wait_for_screen_stable(session)
                    return {}

                capture_stage(session, evidence_dir, stages, "importar", "janela", window_stage)

                def search_stage():
                    session.press("ctrl+k")
                    focused, _ = wait_for_screen_stable(session)
                    session.type_text(IMPORT_FILTER)
                    _, diff = wait_for_screen_change(session, focused, label="filtro da importação")
                    return {"filter": IMPORT_FILTER, "search_frame_diff_bytes": diff}

                capture_stage(session, evidence_dir, stages, "importar", "busca", search_stage)

                def open_stage():
                    before, _ = wait_for_screen_stable(session)
                    session.press("Return")
                    _, diff = wait_for_screen_change(session, before, label="abertura da requisição")
                    return {"request": IMPORT_OPEN_REQUEST, "open_frame_diff_bytes": diff}

                capture_stage(session, evidence_dir, stages, "importar", "aberta", open_stage)

                def url_stage():
                    for _ in range(KEYBOARD_HTTP_TOGGLE_TABS):
                        session.press("Tab")
                    before_toggle, _ = wait_for_screen_stable(session)
                    session.press("space")
                    _, toggle_diff = wait_for_screen_change(
                        session, before_toggle, label="modo HTTP real pelo teclado"
                    )
                    for _ in range(KEYBOARD_URL_TABS - KEYBOARD_HTTP_TOGGLE_TABS):
                        session.press("Tab")
                    wait_for_screen_stable(session)
                    return {
                        "request": IMPORT_OPEN_REQUEST,
                        "http_mode_toggle_diff_bytes": toggle_diff,
                        "url_tabs": KEYBOARD_URL_TABS,
                    }

                capture_stage(session, evidence_dir, stages, "importar", "url", url_stage)

                def paste_stage():
                    baseline, _ = wait_for_screen_stable(session)
                    driver.set_clipboard(IMPORT_COMMAND)
                    session.press("ctrl+v")
                    _, diff = wait_for_screen_change(session, baseline, label="colagem do comando cURL")
                    return {"clipboard_command": IMPORT_COMMAND, "paste_frame_diff_bytes": diff}

                capture_stage(session, evidence_dir, stages, "importar", "colagem", paste_stage)

                def save_stage():
                    wait_for_screen_stable(session)
                    session.press("ctrl+s")
                    deadline = time.perf_counter() + KEYBOARD_SAVE_TIMEOUT_S
                    last = None
                    while time.perf_counter() < deadline:
                        try:
                            document = json.loads(ws_path.read_text(encoding="utf-8"))
                            matches = [
                                request
                                for collection in document.get("collections", [])
                                for request in collection.get("requests", [])
                                if request.get("url") == IMPORT_EXPECTED["url"]
                            ]
                            if len(matches) > 1:
                                raise RuntimeError("O desktop.json ficou com mais de uma requisição importada.")
                            if len(matches) == 1:
                                request = matches[0]
                                mismatches = {
                                    field: request.get(field)
                                    for field, expected in IMPORT_EXPECTED.items()
                                    if request.get(field) != expected
                                }
                                if not mismatches:
                                    _verify_import_workspace(original_document, document)
                                    return {
                                        "imported": {field: request.get(field) for field in IMPORT_FIELD_NAMES},
                                        "request_id": request.get("id"),
                                        "request_count": sum(
                                            len(collection.get("requests", []))
                                            for collection in document.get("collections", [])
                                        ),
                                        "desktop_version": document.get("version"),
                                        "original_requests_unchanged": True,
                                        "new_requests": 1,
                                    }
                                last = mismatches
                            else:
                                last = "requisição importada ainda ausente"
                        except (OSError, ValueError, KeyError, TypeError) as error:
                            last = str(error)
                        time.sleep(POLL_INTERVAL_S)
                    raise RuntimeError(
                        "O desktop.json não recebeu a requisição cURL esperada após Ctrl+S "
                        f"(último estado: {last!r})."
                    )

                capture_stage(session, evidence_dir, stages, "importar", "salvo", save_stage)
        return True, stages, None
    except RuntimeError as error:
        return False, stages, str(error)


def run_open(driver, binary, workspace_path, evidence_dir, timeout_s=DEFAULT_TIMEOUT_S):
    evidence_dir.mkdir(parents=True, exist_ok=True)
    stages = []
    started = time.perf_counter()
    shot = evidence_dir / "abertura-janela.png"
    try:
        if workspace_path is None or not Path(workspace_path).is_file():
            raise RuntimeError(f"Workspace para abrir não encontrado: {workspace_path}")
        workspace_path = Path(workspace_path)
        before = snapshot_file(workspace_path, workspace_path.parent)
        try:
            original_document = json.loads(before[0].decode("utf-8"))
            expected_requests = _workspace_requests(original_document)
        except (UnicodeDecodeError, ValueError, TypeError):
            expected_requests = None
        with tempfile.TemporaryDirectory(prefix="myhttp-abrir-") as temp_dir:
            root = Path(temp_dir)
            measured = driver.open_window(
                binary, workspace_path, root,
                screenshot_path=shot,
                diagnostic_screenshot_path=evidence_dir / "falha-abertura-janela.png",
                timeout_s=timeout_s,
            )
            copy_root = root / "copia"
            copy_path = copy_root / "workspace.json"
            write_private_bytes(copy_path, before[0])
            copy_before = snapshot_file(copy_path, copy_root)
            with driver.open_keyboard_session(
                binary, copy_path, copy_root, scale=1, timeout_s=timeout_s
            ) as session:
                loaded = _press_ctrl_s_and_verify_loaded(
                    session, copy_path, copy_before, expected_requests
                )
        error = verify_file_unchanged(workspace_path, workspace_path.parent, before)
        details = {
            "screenshot": shot.name,
            "screenshot_bytes": measured.screenshot_bytes,
            "window_id": measured.window_id,
            "title": measured.title,
            "workspace_unchanged": error is None,
            **loaded,
        }
        if error is not None:
            details["error"] = error
            stages.append({
                "stage": "janela", "result": "failed",
                "duration_ms": round((time.perf_counter() - started) * 1000, 3),
                "details": details,
            })
            return False, stages, error
        stages.append({
            "stage": "janela", "result": "passed",
            "duration_ms": round((time.perf_counter() - started) * 1000, 3),
            "details": details,
        })
        return True, stages, None
    except RuntimeError as error:
        stages.append({
            "stage": "janela", "result": "failed",
            "duration_ms": round((time.perf_counter() - started) * 1000, 3),
            "details": {"error": redact(str(error))},
        })
        return False, stages, str(error)


def run_recover(driver, binary, evidence_dir, timeout_s=DEFAULT_TIMEOUT_S):
    evidence_dir.mkdir(parents=True, exist_ok=True)
    require = getattr(driver, "require_keyboard", None)
    if callable(require):
        require()
    stages = []
    try:
        with tempfile.TemporaryDirectory(prefix="myhttp-recuperar-") as temp_dir:
            root = Path(temp_dir)
            ws_path = root / "workspace.json"
            original = (json.dumps(make_v1_workspace(), ensure_ascii=False, indent=2) + "\n").encode("utf-8")
            original_document = json.loads(original.decode("utf-8"))
            write_private_bytes(ws_path, original)
            backup_path = Path(str(ws_path) + ".v1.bak")
            with driver.open_keyboard_session(binary, ws_path, root, scale=1, timeout_s=timeout_s) as session:
                def open_stage():
                    session.focus_window()
                    wait_for_screen_stable(session)
                    return {"workspace_version_before": 1}

                capture_stage(session, evidence_dir, stages, "recuperar", "v1-aberto", open_stage)

                def save_stage():
                    wait_for_screen_stable(session)
                    session.press("ctrl+s")
                    deadline = time.perf_counter() + KEYBOARD_SAVE_TIMEOUT_S
                    last = None
                    while time.perf_counter() < deadline:
                        try:
                            document = json.loads(ws_path.read_text(encoding="utf-8"))
                            version = document.get("version")
                            if version == 2 and backup_path.is_file():
                                backup = backup_path.read_bytes()
                                mode = stat.S_IMODE(backup_path.lstat().st_mode)
                                if backup != original:
                                    raise RuntimeError("O backup .v1.bak não é igual ao workspace v1 original.")
                                if mode & 0o077:
                                    raise RuntimeError(f"O backup .v1.bak tem permissão insegura {mode:04o}.")
                                _verify_v1_preserved(original_document, document)
                                return {
                                    "workspace_version_after": version,
                                    "backup_file": backup_path.name,
                                    "backup_equals_original": True,
                                    "backup_mode": f"{mode:04o}",
                                    "v1_collection_preserved": True,
                                    "v1_request_preserved": True,
                                    "v1_environment_preserved": True,
                                }
                            last = f"versão={version!r}, backup={backup_path.is_file()}"
                        except (OSError, ValueError, TypeError) as error:
                            last = str(error)
                        time.sleep(POLL_INTERVAL_S)
                    raise RuntimeError(
                        "O workspace v1 não virou v2 com backup .v1.bak após Ctrl+S "
                        f"(último estado: {last!r})."
                    )

                capture_stage(session, evidence_dir, stages, "recuperar", "salvo-v2", save_stage)
            backup = backup_path.read_bytes()
            if backup != original:
                raise RuntimeError("O backup .v1.bak não é igual ao workspace v1 original.")
            write_private_bytes(ws_path, backup)
            if ws_path.read_bytes() != original:
                raise RuntimeError("A restauração do backup não devolveu o workspace v1 original.")
            started = time.perf_counter()
            shot = evidence_dir / "recuperar-restaurado-v1.png"
            try:
                measured = driver.open_window(
                    binary, ws_path, root / "restaurado",
                    screenshot_path=shot,
                    diagnostic_screenshot_path=evidence_dir / "falha-recuperar-restaurado-v1.png",
                    timeout_s=timeout_s,
                )
                after = ws_path.read_bytes()
                if after != original:
                    raise RuntimeError("O workspace v1 restaurado mudou ao apenas abrir a janela.")
                restored = json.loads(after.decode("utf-8"))
                if restored.get("version") != 1:
                    raise RuntimeError("O workspace restaurado não continua no formato v1.")
                with tempfile.TemporaryDirectory(prefix="myhttp-restaurado-copia-") as copy_dir:
                    copy_root = Path(copy_dir)
                    copy_path = copy_root / "workspace.json"
                    write_private_bytes(copy_path, original)
                    copy_before = snapshot_file(copy_path, copy_root)
                    with driver.open_keyboard_session(
                        binary, copy_path, copy_root, scale=1, timeout_s=timeout_s
                    ) as session:
                        loaded = _press_ctrl_s_and_verify_loaded(
                            session, copy_path, copy_before,
                            _workspace_requests(original_document),
                        )
                if ws_path.read_bytes() != original:
                    raise RuntimeError("O workspace v1 restaurado mudou durante a prova de carga.")
            except RuntimeError as error:
                stages.append({
                    "stage": "restaurado-v1", "result": "failed",
                    "duration_ms": round((time.perf_counter() - started) * 1000, 3),
                    "details": {"error": redact(str(error))},
                })
                raise
            stages.append({
                "stage": "restaurado-v1", "result": "passed",
                "duration_ms": round((time.perf_counter() - started) * 1000, 3),
                "details": {
                    "screenshot": shot.name,
                    "screenshot_bytes": measured.screenshot_bytes,
                    "window_id": measured.window_id,
                    "title": measured.title,
                    "workspace_version": 1,
                    "workspace_unchanged_after_open": True,
                    "workspace_equals_backup": True,
                    **loaded,
                },
            })
        return True, stages, None
    except RuntimeError as error:
        return False, stages, str(error)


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
    parser.add_argument(
        "mode", choices=("smoke", "benchmark", "keyboard", "open", "import", "recover"),
        help="Modo: smoke, benchmark, keyboard, open, import ou recover",
    )
    parser.add_argument("binary", type=Path, help="Caminho do binário da janela")
    parser.add_argument("evidence", type=Path, help="Diretório de evidências")
    parser.add_argument("--workspace", type=Path, help="Workspace existente para o modo open")
    args = parser.parse_args(argv)
    if args.mode == "open" and args.workspace is None:
        parser.error("o modo open exige --workspace CAMINHO")

    binary = args.binary.resolve()
    args.evidence.mkdir(parents=True, exist_ok=True)
    if not binary.is_file() or not os.access(binary, os.X_OK):
        message = f"Binário da janela indisponível ou sem permissão de execução: {binary}"
        if args.mode == "smoke":
            write_smoke_evidence(args.evidence, False, [], top_error=message)
        elif args.mode == "keyboard":
            write_keyboard_evidence(args.evidence, False, [], top_error=message)
        elif args.mode == "import":
            write_import_evidence(args.evidence, False, [], top_error=message)
        elif args.mode == "recover":
            write_recover_evidence(args.evidence, False, [], top_error=message)
        elif args.mode == "open":
            write_open_evidence(args.evidence, False, [], top_error=message)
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
    keyboard_scales = []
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
            if args.mode == "keyboard":
                passed, keyboard_scales = run_keyboard(driver, binary, args.evidence)
                write_keyboard_evidence(args.evidence, passed, keyboard_scales)
                if not passed:
                    failed = next((s for s in keyboard_scales if s["result"] == "failed"), None)
                    details = failed.get("error") if failed else None
                    print(f"Falha no modo teclado: {details}" if details else "Fluxo de teclado falhou.", file=sys.stderr)
                    return 1
                print("Fluxo de teclado aprovado em 100% e 200%: URL salva e resposta exibida.")
                return 0
            if args.mode == "import":
                passed, stages, error = run_import(driver, binary, args.evidence)
                write_import_evidence(args.evidence, passed, stages, top_error=error)
                if not passed:
                    print(f"Falha na importação cURL: {error}", file=sys.stderr)
                    return 1
                print("Importação de comando cURL pelo teclado aprovada e gravada no desktop.json.")
                return 0
            if args.mode == "recover":
                passed, stages, error = run_recover(driver, binary, args.evidence)
                write_recover_evidence(args.evidence, passed, stages, top_error=error)
                if not passed:
                    print(f"Falha na recuperação do workspace v1: {error}", file=sys.stderr)
                    return 1
                print("Workspace v1 migrado para v2 com backup e restaurado para abrir de novo.")
                return 0
            if args.mode == "open":
                passed, stages, error = run_open(driver, binary, args.workspace, args.evidence)
                write_open_evidence(args.evidence, passed, stages, top_error=error)
                if not passed:
                    print(f"Falha ao abrir o workspace: {error}", file=sys.stderr)
                    return 1
                print("Janela aberta com o workspace existente sem alterar o arquivo.")
                return 0
            report = run_benchmark(driver, binary)
            bench.write_output(args.evidence / "benchmark-desktop.json", json.dumps(report, ensure_ascii=False, indent=2) + "\n")
            bench.write_output(args.evidence / "benchmark-desktop.md", format_markdown(report))
            print(f"Medição da janela aprovada para {len(DEFAULT_SIZES)} tamanhos de coleção.")
            return 0
    except RuntimeError as error:
        if args.mode == "smoke":
            write_smoke_evidence(args.evidence, False, stages, top_error=error)
        elif args.mode == "keyboard":
            write_keyboard_evidence(args.evidence, False, keyboard_scales, top_error=error)
        elif args.mode == "import":
            write_import_evidence(args.evidence, False, stages, top_error=error)
        elif args.mode == "recover":
            write_recover_evidence(args.evidence, False, stages, top_error=error)
        elif args.mode == "open":
            write_open_evidence(args.evidence, False, stages, top_error=error)
        print(f"Falha na execução da janela: {redact(str(error))}", file=sys.stderr)
        return 1
    finally:
        if previous is not None:
            signal.signal(signal.SIGTERM, previous)


if __name__ == "__main__":
    raise SystemExit(main())
