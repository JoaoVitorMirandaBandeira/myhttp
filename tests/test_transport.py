import errno
import json
import os
import shutil
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

from myhttp.core import Request, prepare
from myhttp.transport import MAX_BODY, PREVIEW, Cancelled, Response, send


class PreviewTests(unittest.TestCase):
    def test_challenge_is_reported_only_for_final_response(self):
        response = Response(401, 0, "HTTP/1.1 200 Connection established\r\n"
                            "Proxy-Authenticate: Basic\r\n\r\n"
                            "HTTP/2 401\r\nwww-authenticate: Bearer\r\n\r\n", b"", "")
        self.assertTrue(response.has_header("WWW-Authenticate"))
        self.assertFalse(response.has_header("Proxy-Authenticate"))

    def test_previews_json_binary_and_truncated_utf8(self):
        raw, pretty, clipped = Response(200, 0.1, "", b'{"a":1}', "application/json").preview()
        self.assertEqual(raw, '{"a":1}')
        self.assertEqual(pretty, '{\n  "a": 1\n}')
        self.assertFalse(clipped)
        self.assertEqual(Response(200, 0, "", b"\x00", "").preview(), (None, None, False))
        self.assertEqual(Response(200, 0, "", b"00", "text/plain; charset=hex").preview(),
                         (None, None, False))
        body = b"a" * (PREVIEW - 1) + "ã".encode()
        raw, pretty, clipped = Response(200, 0, "", body, "").preview()
        self.assertEqual(len(raw), PREVIEW - 1)
        self.assertIsNone(pretty)
        self.assertTrue(clipped)


class SubprocessTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.executable = Path(self.directory.name) / "curl"

    def fake_curl(self, code):
        self.executable.write_text(f"#!{sys.executable}\n{code}", encoding="utf-8")
        self.executable.chmod(0o700)
        return patch("myhttp.transport.shutil.which", return_value=str(self.executable))

    def test_curl_receives_auth_in_stdin_instead_of_arguments(self):
        script = """import json
import sys
from pathlib import Path
argv = sys.argv[1:]
config = sys.stdin.read().splitlines()
assert argv[0] == '--disable'
assert '--location' not in argv
assert all('private-token' not in word for word in argv)
assert config == ['url = "https://example.com/?v=1"', 'header = "Authorization: Bearer private-token"']
Path(argv[argv.index('--dump-header') + 1]).write_text('HTTP/2 422\\n')
Path(argv[argv.index('--output') + 1]).write_bytes(b'{"ok": false}')
print('422\\n0.035\\napplication/json', end='')
"""
        request = Request(url="https://example.com/?v=1", auth_type="Bearer", auth_value="private-token")
        with self.fake_curl(script):
            response = send(prepare(request, {}), threading.Event())
        self.assertEqual(response.status, 422)
        self.assertEqual(response.seconds, 0.035)
        self.assertEqual(json.loads(response.body), {"ok": False})

    def test_cancel_interrupts_running_curl(self):
        cancelled = threading.Event()
        timer = threading.Timer(0.2, cancelled.set)
        timer.start()
        try:
            with self.fake_curl("import time\ntime.sleep(30)\n"), self.assertRaises(Cancelled):
                send(prepare(Request(url="https://example.com"), {}), cancelled)
        finally:
            timer.cancel()


class ServerHandler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/large":
            self.send_response(200)
            self.send_header("Content-Length", str(MAX_BODY + 1))
            self.end_headers()
            return
        self.send_response(302)
        self.send_header("Location", "/elsewhere")
        self.end_headers()

    def do_HEAD(self):
        self.send_response(204)
        self.end_headers()

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        data = json.dumps({"path": self.path, "body": body.decode(),
                           "auth": self.headers.get("Authorization")}).encode()
        self.send_response(201)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


@unittest.skipUnless(shutil.which("curl"), "curl ausente")
class HTTPIntegrationTests(unittest.TestCase):
    def setUp(self):
        try:
            self.server = ThreadingHTTPServer(("127.0.0.1", 0), ServerHandler)
        except OSError as error:
            if error.errno not in (errno.EACCES, errno.EPERM) or os.environ.get("MYHTTP_REQUIRE_NETWORK"):
                raise
            self.skipTest(f"O ambiente bloqueia sockets locais: {error}")
        self.addCleanup(self.server.server_close)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.shutdown)
        self.base = f"http://127.0.0.1:{self.server.server_port}"

    def send(self, **kwargs):
        return send(prepare(Request(**kwargs), {}), threading.Event())

    def test_posts_body_and_reports_status_headers_and_time(self):
        response = self.send(method="POST", url=self.base + "/items", params="q=dois itens",
                             auth_type="Bearer", auth_value="teste", body_type="JSON", body='{"a":1}')
        self.assertEqual(response.status, 201)
        self.assertGreaterEqual(response.seconds, 0)
        self.assertIn("Content-Type: application/json", response.headers)
        self.assertEqual(json.loads(response.body), {
            "path": "/items?q=dois+itens", "body": '{"a":1}', "auth": "Bearer teste",
        })

    def test_redirect_head_and_limit(self):
        self.assertEqual(self.send(url=self.base).status, 302)
        head = self.send(method="HEAD", url=self.base)
        self.assertEqual((head.status, head.body), (204, b""))
        with self.assertRaisesRegex(RuntimeError, "16 MiB"):
            self.send(url=self.base + "/large")
