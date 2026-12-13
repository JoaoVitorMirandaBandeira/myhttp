import json
import stat
import tempfile
import unittest
from pathlib import Path

from myhttp.core import Collection, Environment, Request, Workspace, import_postman, prepare


class RequestTests(unittest.TestCase):
    def test_combines_variables_auth_and_repeated_query_parameters(self):
        request = Request(
            method="patch", url="{{host}}/todos?existing=%2B#local",
            params="tag=um dois\ntag=três", headers="Accept: application/json\nAuthorization: antigo",
            body_type="JSON", body='{"name":"{{name}}"}', auth_type="Bearer", auth_value="{{token}}",
        )
        result = prepare(request, {
            "host": "{{scheme}}://localhost:8080", "scheme": "http", "token": "teste", "name": "João",
        })
        self.assertEqual(result.method, "PATCH")
        self.assertEqual(result.url, "http://localhost:8080/todos?existing=%2B&tag=um+dois&tag=tr%C3%AAs")
        self.assertEqual(result.headers, [
            ("Accept", "application/json"), ("Authorization", "Bearer teste"),
            ("Content-Type", "application/json"),
        ])
        self.assertEqual(json.loads(result.body), {"name": "João"})

    def test_validates_variables_and_request_boundaries(self):
        for request, variables, message in (
            (Request(url="{{missing}}"), {}, "indefinida"),
            (Request(url="{{one}}"), {"one": "{{two}}", "two": "{{one}}"}, "circular"),
            (Request(url="file:///etc/hosts"), {}, "http"),
            (Request(url="https://user:test@example.com"), {}, "credenciais"),
            (Request(url="https://example.com", headers="Token: {{token}}"),
             {"token": "test\r\nX-Extra: true"}, "cabeçalho"),
            (Request(method="HEAD", url="https://example.com", body_type="Texto"), {}, "HEAD"),
        ):
            with self.subTest(message=message), self.assertRaisesRegex(ValueError, message):
                prepare(request, variables)

    def test_form_and_basic_auth_keep_explicit_content_type(self):
        request = Request(method="POST", url="https://example.com", auth_type="Basic",
                          auth_name="user", auth_value="pass", body_type="Formulário",
                          body="name=um dois\nempty=", headers="content-type: custom")
        prepared = prepare(request, {})
        self.assertEqual(prepared.body, b"name=um+dois&empty=")
        self.assertEqual(prepared.headers, [("content-type", "custom"),
                                           ("Authorization", "Basic dXNlcjpwYXNz")])


class WorkspaceTests(unittest.TestCase):
    def test_workspace_round_trip_and_private_file(self):
        environment = Environment("Local", {"baseUrl": "http://localhost:8080"})
        collection = Collection("API", [Request(name="Listar", url="{{baseUrl}}/items")], {"a": "b"})
        workspace = Workspace([collection], [environment], environment.id)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "myhttp/workspace.json"
            self.assertEqual(Workspace.load(path).collections[0].name, "Minhas requisições")
            workspace.save(path)
            self.assertEqual(Workspace.load(path), workspace)
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            self.assertEqual(list(path.parent.iterdir()), [path])
            workspace.collections[0].name = "Atualizada"
            workspace.save(path)
            self.assertEqual(Workspace.load(path), workspace)

    def test_incompatible_workspace_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "workspace.json"
            path.write_text('{"version": 2}')
            with self.assertRaisesRegex(ValueError, "incompatível"):
                Workspace.load(path)


class ImportTests(unittest.TestCase):
    def test_nested_collection_migrates_request_details(self):
        data = {
            "info": {"name": "Coleção"},
            "auth": {"type": "bearer", "bearer": [{"key": "token", "value": "{{token}}"}]},
            "variable": [{"key": "baseUrl", "value": "http://localhost:8080"}],
            "item": [{
                "name": "Pasta",
                "item": [{
                    "name": "Editar",
                    "event": [{"listen": "test", "script": {"exec": ["throw Error()"]}}],
                    "request": {
                        "method": "PUT",
                        "url": {
                            "raw": "{{baseUrl}}/items/:id?a=1&hidden=2",
                            "query": [{"key": "a", "value": "1"},
                                      {"key": "hidden", "value": "2", "disabled": True}],
                            "variable": [{"key": "id", "value": "42"}],
                        },
                        "body": {"mode": "raw", "raw": "{}", "options": {"raw": {"language": "json"}}},
                        "header": [{"key": "Accept", "value": "application/json"}],
                    },
                }, {
                    "name": "Público", "request": {"url": "{{baseUrl}}", "auth": {"type": "noauth"}},
                }, {
                    "name": "Upload", "request": {"url": "{{baseUrl}}", "body": {"mode": "formdata"}},
                }],
            }],
        }
        collection, notes = import_postman(data)
        self.assertEqual(notes, {"Scripts", "Corpo formdata"})
        request = collection.requests[0]
        self.assertEqual(request.folder, "Pasta")
        self.assertEqual(request.params, "a=1")
        self.assertEqual(request.body_type, "JSON")
        self.assertEqual(collection.requests[1].auth_type, "Nenhuma")
        prepared = prepare(request, {**collection.variables, "token": "teste"})
        self.assertEqual(prepared.url, "http://localhost:8080/items/42?a=1")
        self.assertIn(("Authorization", "Bearer teste"), prepared.headers)

    def test_imports_local_environment_without_disabled_values(self):
        env, notes = import_postman({
            "name": "Dev", "_postman_variable_scope": "environment",
            "values": [{"key": "token", "value": "test", "enabled": True},
                       {"key": "off", "value": "other", "enabled": False}],
        })
        self.assertIsInstance(env, Environment)
        self.assertEqual(env.variables, {"token": "test"})
        self.assertFalse(notes)
