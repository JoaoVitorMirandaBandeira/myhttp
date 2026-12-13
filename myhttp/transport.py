"""Run a single HTTP exchange through the installed curl."""
import codecs
import json
import re
import shutil
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path

MAX_BODY = 16 * 1024 * 1024
PREVIEW = 512 * 1024


@dataclass
class Response:
    status: int
    seconds: float
    headers: str
    body: bytes
    content_type: str

    def has_header(self, name):
        """Look at the final header block, excluding proxy and interim responses."""
        headers = re.split(r"(?m)^HTTP/[^\n]*\n", self.headers)[-1]
        return any(line.partition(":")[0].casefold() == name.casefold()
                   for line in headers.splitlines() if ":" in line)

    def preview(self):
        data = self.body[:PREVIEW]
        clipped = len(self.body) > PREVIEW
        media_type = self.content_type.partition(";")[0].strip().lower()
        charset = re.search(r'charset\s*=\s*["\']?([^;"\'\s]+)', self.content_type, re.I)
        encoding = charset[1] if charset else "utf-8-sig"
        try:
            decoder = codecs.getincrementaldecoder(encoding)(errors="strict")
            value = decoder.decode(data, final=not clipped)
        except (UnicodeError, LookupError, TypeError, ValueError):
            return None, None, clipped
        if not isinstance(value, str) or any(ord(char) < 32 and char not in "\n\r\t\f" for char in value):
            return None, None, clipped
        pretty = None
        if not clipped and ("json" in media_type or value.lstrip().startswith(("{", "["))):
            try:
                pretty = json.dumps(json.loads(value), ensure_ascii=False, indent=2)
                pretty = pretty.encode("utf-8", errors="backslashreplace").decode()
            except (ValueError, RecursionError):
                pass
        return value, pretty, clipped


class Cancelled(Exception):
    pass


def quote_config(value):
    escaped = value.replace("\\", "\\\\").replace('"', '\\"').replace("\t", "\\t")
    return f'"{escaped}"'


def send(request, cancelled):
    if cancelled.is_set():
        raise Cancelled
    curl = shutil.which("curl")
    if not curl:
        raise RuntimeError("Instale o curl para enviar requisições.")

    with tempfile.TemporaryDirectory(prefix="myhttp-") as directory:
        body = Path(directory) / "body"
        headers = Path(directory) / "headers"
        command = [curl, "--disable", "--silent", "--show-error", "--globoff",
                   "--proto", "=http,https", "--max-time", "30", "--connect-timeout", "10",
                   "--max-filesize", str(MAX_BODY), "--dump-header", str(headers),
                   "--output", str(body), "--write-out", "%{http_code}\n%{time_total}\n%{content_type}",
                   "--request", request.method, "--config", "-"]
        config = [f"url = {quote_config(request.url)}"]
        for name, value in request.headers:
            header = f"{name}: {value}" if value else f"{name};"
            config.append(f"header = {quote_config(header)}")

        if request.method == "HEAD":
            command.append("--head")
        if request.body is not None:
            upload = Path(directory) / "upload"
            upload.write_bytes(request.body)
            command.extend(("--data-binary", f"@{upload}"))

        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as process:
            pending = ("\n".join(config) + "\n").encode()
            while True:
                if cancelled.is_set():
                    process.kill()
                    process.communicate()
                    raise Cancelled
                try:
                    metadata, error = process.communicate(input=pending, timeout=0.1)
                    break
                except subprocess.TimeoutExpired:
                    pending = None
            if process.returncode:
                if process.returncode == 63:
                    raise RuntimeError("A resposta ultrapassou o limite de 16 MiB.")
                raise RuntimeError(error.decode(errors="replace").strip() or "Falha de transporte.")

        status, seconds, content_type = metadata.decode(errors="replace").split("\n", 2)
        return Response(int(status), float(seconds), headers.read_text(errors="replace"),
                        body.read_bytes() if body.exists() and request.method != "HEAD" else b"",
                        content_type)
