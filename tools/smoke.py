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
    authorization_received = False

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path != "/protegido":
            self.send_error(404)
            return
        if self.headers.get("Authorization") == f"Bearer {SYNTHETIC_TOKEN}":
            SmokeHandler.authorization_received = True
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

    def execute(arguments):
        try:
            return run_engine(binary, arguments), None
        except subprocess.TimeoutExpired:
            return None, "tempo limite excedido"
        except OSError as error:
            reason = error.strerror or type(error).__name__
            return None, f"falha ao executar o binário: {reason}"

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
            result, error = execute(
                [
                    "--workspace",
                    str(destination),
                    "import-postman",
                    str(source),
                ]
            )
            passed = (
                result is not None
                and result.returncode == 0
                and destination.is_file()
            )
            details = {
                "exit_code": result.returncode if result is not None else None
            }
            if error is not None:
                details["error"] = error
            elif not passed:
                details["error"] = redact(result.stderr.strip())[-500:]
            record("import-postman", passed, started, details)
            if not passed:
                write_evidence()
                print(f"Falha em import-postman: {details}", file=sys.stderr)
                return 1

            started = time.perf_counter()
            mode = None
            workspace = {}
            saved_error = None
            try:
                mode = stat.S_IMODE(destination.stat().st_mode)
                workspace = json.loads(destination.read_text(encoding="utf-8"))
            except OSError:
                saved_error = "falha ao ler o workspace"
            except json.JSONDecodeError:
                saved_error = "workspace não contém JSON válido"
            else:
                if not isinstance(workspace, dict):
                    saved_error = "workspace JSON não é um objeto"
                    workspace = {}
            collections = workspace.get("collections")
            if not isinstance(collections, list):
                collections = []
            requests = []
            if collections and isinstance(collections[0], dict):
                candidate = collections[0].get("requests")
                if isinstance(candidate, list):
                    requests = candidate
            if requests and isinstance(requests[0], dict):
                candidate_id = requests[0].get("id")
                if isinstance(candidate_id, str) and candidate_id:
                    request_id = candidate_id
            passed = (
                saved_error is None
                and mode == 0o600
                and workspace.get("version") == 2
                and bool(request_id)
            )
            details = {
                "permission": f"{mode:04o}" if mode is not None else None,
                "workspace_version": workspace.get("version"),
                "requests": len(requests),
            }
            if saved_error is not None:
                details["error"] = saved_error
            record("saved-file", passed, started, details)
            if not passed:
                write_evidence()
                print(f"Falha em saved-file: {details}", file=sys.stderr)
                return 1

            started = time.perf_counter()
            result, error = execute(
                ["--workspace", str(destination), "inspect"]
            )
            details = {
                "exit_code": result.returncode if result is not None else None
            }
            passed = (
                result is not None
                and result.returncode == 0
                and "1 requisição" in (result.stdout or "")
            )
            if error is not None:
                details["error"] = error
            elif not passed:
                details["error"] = redact(result.stderr.strip())[-500:]
            record("inspect", passed, started, details)
            if not passed:
                write_evidence()
                print(f"Falha em inspect: {details}", file=sys.stderr)
                return 1

            started = time.perf_counter()
            result, error = execute(
                ["--workspace", str(destination), "check", request_id]
            )
            details = {
                "exit_code": result.returncode if result is not None else None
            }
            passed = (
                result is not None
                and result.returncode == 0
                and "GET ·" in (result.stdout or "")
                and "pronta." in (result.stdout or "")
            )
            details["method"] = "GET"
            if error is not None:
                details["error"] = error
            elif not passed:
                details["error"] = redact(result.stderr.strip())[-500:]
            record("check", passed, started, details)
            if not passed:
                write_evidence()
                print(f"Falha em check: {details}", file=sys.stderr)
                return 1

            SmokeHandler.authorization_received = False
            started = time.perf_counter()
            result, error = execute(
                [
                    "--workspace",
                    str(destination),
                    "send",
                    request_id,
                    "--json",
                    "--timeout-ms",
                    "5000",
                ]
            )
            details = {
                "exit_code": result.returncode if result is not None else None
            }
            passed = result is not None and result.returncode == 0
            if error is not None:
                details["error"] = error
                passed = False
            elif passed:
                try:
                    response = json.loads(result.stdout)
                except json.JSONDecodeError:
                    response = None
                    details["error"] = "resposta não contém JSON válido"
                if not isinstance(response, dict):
                    response = {}
                    details.setdefault(
                        "error", "resposta JSON não é um objeto"
                    )
                status = response.get("status")
                version = response.get("version", "")
                auth_challenge = response.get("auth_challenge")
                body_bytes = response.get("body_bytes", 0)
                authorization_received = SmokeHandler.authorization_received
                passed = (
                    "error" not in details
                    and status == 401
                    and isinstance(version, str)
                    and version.startswith("HTTP/")
                    and auth_challenge is True
                    and isinstance(body_bytes, int)
                    and not isinstance(body_bytes, bool)
                    and body_bytes > 0
                    and authorization_received
                )
                if not authorization_received and "error" not in details:
                    details["error"] = (
                        "cabeçalho Authorization esperado não chegou"
                    )
                details.update(
                    {
                        "http_status": status,
                        "http_version": version,
                        "auth_challenge": auth_challenge,
                        "body_bytes": body_bytes,
                        "authorization_received": authorization_received,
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
