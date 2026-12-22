#!/usr/bin/env python3
"""Executa um smoke test ponta a ponta do motor myhttp-engine em loopback."""

import argparse
import json
import stat
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

SYNTHETIC_TOKEN = "token-sintetico-smoke"
STAGES = (
    "import-postman",
    "saved-file",
    "inspect",
    "check",
    "send-401",
)


class SmokeHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path != "/protegido":
            self.send_error(404)
            return
        body = b'{"erro":"credencial-invalida"}'
        self.send_response(401)
        self.send_header("WWW-Authenticate", 'Bearer realm="smoke"')
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def redact(text):
    return text.replace(SYNTHETIC_TOKEN, "[redigido]")


def make_collection(port):
    return {
        "info": {
            "name": "Smoke sintético",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json",
        },
        "auth": {
            "type": "bearer",
            "bearer": [{"key": "token", "value": SYNTHETIC_TOKEN}],
        },
        "item": [
            {
                "name": "Pasta smoke",
                "item": [
                    {
                        "name": "Acesso protegido",
                        "request": {
                            "method": "GET",
                            "header": [{"key": "Accept", "value": "application/json"}],
                            "url": f"http://127.0.0.1:{port}/protegido",
                        },
                    }
                ],
            }
        ],
    }


def run_engine(binary, arguments):
    return subprocess.run(
        [str(binary), *arguments],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="Caminho do binário myhttp-engine")
    parser.add_argument("evidence", type=Path, help="Diretório para smoke.json")
    args = parser.parse_args(argv)

    binary = args.binary.resolve()
    stages = []
    success = False

    def record(stage, passed, started, details):
        stages.append(
            {
                "stage": stage,
                "result": "passed" if passed else "failed",
                "duration_ms": round((time.perf_counter() - started) * 1000, 3),
                "details": details,
            }
        )

    def write_evidence():
        args.evidence.mkdir(parents=True, exist_ok=True)
        completed = {entry["stage"] for entry in stages}
        for stage in STAGES:
            if stage not in completed:
                stages.append(
                    {
                        "stage": stage,
                        "result": "skipped",
                        "duration_ms": 0,
                        "details": {},
                    }
                )
        document = {"success": success, "stages": stages}
        (args.evidence / "smoke.json").write_text(
            json.dumps(document, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )

    if not binary.is_file():
        print(f"Binário não encontrado: {binary}", file=sys.stderr)
        return 1

    server = ThreadingHTTPServer(("127.0.0.1", 0), SmokeHandler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="myhttp-smoke-") as directory:
            root = Path(directory)
            source = root / "collection.postman.json"
            destination = root / "workspace.json"
            source.write_text(
                json.dumps(make_collection(server.server_address[1]), ensure_ascii=False),
                encoding="utf-8",
            )

            request_id = None
            failed = False

            started = time.perf_counter()
            result = run_engine(
                binary,
                [
                    "--workspace",
                    str(destination),
                    "import-postman",
                    str(source),
                ],
            )
            passed = result.returncode == 0 and destination.is_file()
            details = {"exit_code": result.returncode}
            if not passed:
                details["error"] = redact(result.stderr.strip())[-500:]
            record("import-postman", passed, started, details)
            if not passed:
                write_evidence()
                print(f"Falha em import-postman: {details}", file=sys.stderr)
                return 1

            started = time.perf_counter()
            mode = stat.S_IMODE(destination.stat().st_mode)
            try:
                workspace = json.loads(destination.read_text(encoding="utf-8"))
            except json.JSONDecodeError:
                workspace = {}
            collections = workspace.get("collections") or []
            requests = collections[0].get("requests", []) if collections else []
            if requests:
                request_id = requests[0].get("id")
            passed = (
                mode == 0o600
                and workspace.get("version") == 2
                and bool(request_id)
            )
            details = {
                "permission": f"{mode:04o}",
                "workspace_version": workspace.get("version"),
                "requests": len(requests),
            }
            record("saved-file", passed, started, details)
            if not passed:
                write_evidence()
                print(f"Falha em saved-file: {details}", file=sys.stderr)
                return 1

            started = time.perf_counter()
            result = run_engine(binary, ["--workspace", str(destination), "inspect"])
            passed = result.returncode == 0 and "1 requisição" in result.stdout
            details = {"exit_code": result.returncode}
            if not passed:
                details["error"] = redact(result.stderr.strip())[-500:]
            record("inspect", passed, started, details)
            if not passed:
                write_evidence()
                print(f"Falha em inspect: {details}", file=sys.stderr)
                return 1

            started = time.perf_counter()
            result = run_engine(
                binary, ["--workspace", str(destination), "check", request_id]
            )
            passed = (
                result.returncode == 0
                and "GET ·" in result.stdout
                and "pronta." in result.stdout
            )
            details = {"exit_code": result.returncode, "method": "GET"}
            if not passed:
                details["error"] = redact(result.stderr.strip())[-500:]
            record("check", passed, started, details)
            if not passed:
                write_evidence()
                print(f"Falha em check: {details}", file=sys.stderr)
                return 1

            started = time.perf_counter()
            result = run_engine(
                binary,
                [
                    "--workspace",
                    str(destination),
                    "send",
                    request_id,
                    "--json",
                    "--timeout-ms",
                    "5000",
                ],
            )
            details = {"exit_code": result.returncode}
            passed = result.returncode == 0
            if passed:
                try:
                    response = json.loads(result.stdout)
                except json.JSONDecodeError:
                    response = {}
                status = response.get("status")
                version = response.get("version", "")
                passed = (
                    status == 401
                    and isinstance(version, str)
                    and version.startswith("HTTP/")
                    and response.get("auth_challenge") is True
                    and response.get("body_bytes", 0) > 0
                )
                details.update(
                    {
                        "http_status": status,
                        "http_version": version,
                        "auth_challenge": response.get("auth_challenge"),
                        "body_bytes": response.get("body_bytes"),
                    }
                )
            else:
                details["error"] = redact(result.stderr.strip())[-500:]
            record("send-401", passed, started, details)
            failed = not passed
            success = not failed
            write_evidence()
            if failed:
                print(f"Falha em send-401: {details}", file=sys.stderr)
                return 1
            print(
                "Smoke test aprovado: importação, salvamento 0600, inspect, check e HTTP 401."
            )
            return 0
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


if __name__ == "__main__":
    raise SystemExit(main())
