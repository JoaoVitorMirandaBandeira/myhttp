"""Request editing, Postman import, and local storage."""
import base64
import json
import os
import re
import tempfile
from dataclasses import asdict, dataclass, field
from pathlib import Path
from urllib.parse import urlencode, urlsplit, urlunsplit
from uuid import uuid4

TOKEN = re.compile(r"[!#$%&'*+.^_`|~0-9A-Za-z-]+")
VARIABLE = re.compile(r"\{\{\s*([^{}]+?)\s*\}\}")
METHODS = ("GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS")
BODY_TYPES = ("Nenhum", "JSON", "Texto", "Formulário")
AUTH_TYPES = ("Nenhuma", "Bearer", "Basic", "API key no header", "API key na URL")


def uid():
    return uuid4().hex


def validate_fields(*values):
    if any(not isinstance(value, str) or "\x00" in value for value in values):
        raise ValueError("O workspace contém um campo de texto inválido.")
    for value in values:
        value.encode("utf-8")


def validate_variables(values):
    if not isinstance(values, dict):
        raise ValueError("As variáveis precisam estar em um objeto JSON.")
    for key, value in values.items():
        validate_fields(key, value)


def parse_pairs(text, separator):
    result = []
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip():
            continue
        name, found, value = line.partition(separator)
        if not found or not name.strip():
            raise ValueError(f"Linha {number}: use nome{separator}valor.")
        result.append((name.strip(), value.lstrip() if separator == ":" else value))
    return result


@dataclass
class Request:
    name: str = ""
    method: str = "GET"
    url: str = ""
    headers: str = ""
    params: str = ""
    body_type: str = "Nenhum"
    body: str = ""
    auth_type: str = "Nenhuma"
    auth_name: str = ""
    auth_value: str = ""
    folder: str = ""
    id: str = field(default_factory=uid)

    def __post_init__(self):
        validate_fields(*vars(self).values())
        if self.body_type not in BODY_TYPES or self.auth_type not in AUTH_TYPES:
            raise ValueError("Tipo de corpo ou autenticação inválido.")


@dataclass
class Collection:
    name: str
    requests: list[Request] = field(default_factory=list)
    variables: dict[str, str] = field(default_factory=dict)
    id: str = field(default_factory=uid)

    def __post_init__(self):
        validate_fields(self.name, self.id)
        validate_variables(self.variables)


@dataclass
class Environment:
    name: str
    variables: dict[str, str] = field(default_factory=dict)
    id: str = field(default_factory=uid)

    def __post_init__(self):
        validate_fields(self.name, self.id)
        validate_variables(self.variables)


@dataclass
class Workspace:
    collections: list[Collection] = field(default_factory=lambda: [Collection("Minhas requisições")])
    environments: list[Environment] = field(default_factory=list)
    active_environment: str = ""

    @classmethod
    def load(cls, path):
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return cls()
        if data.get("version") != 1:
            raise ValueError("Versão do workspace incompatível.")
        return cls(
            [Collection(entry["name"], [Request(**r) for r in entry["requests"]],
                        entry["variables"], entry["id"]) for entry in data["collections"]],
            [Environment(**entry) for entry in data["environments"]],
            data.get("active_environment", ""),
        )

    def save(self, path):
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8",
                                         dir=path.parent, delete=False) as stream:
            temporary = Path(stream.name)
            try:
                json.dump({"version": 1, **asdict(self)}, stream, ensure_ascii=False, indent=2)
                stream.write("\n")
                stream.flush()
                os.fsync(stream.fileno())
                stream.close()
                temporary.replace(path)
            finally:
                temporary.unlink(missing_ok=True)


def workspace_path():
    return Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share") / "myhttp/workspace.json"


@dataclass
class PreparedRequest:
    method: str
    url: str
    headers: list[tuple[str, str]]
    body: bytes | None


def prepare(request, variables):
    def resolve(text, stack=()):
        def substitute(match):
            key = match[1].strip()
            if key not in variables:
                raise ValueError(f"Variável indefinida: {key}")
            if key in stack or len(stack) >= 32:
                raise ValueError(f"Referência circular ou muito profunda: {key}")
            return resolve(variables[key], (*stack, key))
        return VARIABLE.sub(substitute, text)

    method = request.method.strip().upper()
    if not TOKEN.fullmatch(method):
        raise ValueError("Informe um método HTTP válido.")
    url = resolve(request.url.strip())
    if any(ord(char) < 33 or ord(char) == 127 for char in url):
        raise ValueError("A URL contém espaços ou caracteres de controle.")
    parts = urlsplit(url)
    if parts.scheme not in {"http", "https"} or not parts.hostname or parts.username is not None:
        raise ValueError("Use uma URL http:// ou https:// sem credenciais embutidas.")
    _ = parts.port

    headers = [(resolve(name), resolve(value)) for name, value in parse_pairs(request.headers, ":")]
    params = [(resolve(name), resolve(value)) for name, value in parse_pairs(request.params, "=")]

    def set_header(name, value):
        headers[:] = [(key, current) for key, current in headers if key.lower() != name.lower()]
        headers.append((name, value))

    if request.auth_type == "Bearer":
        set_header("Authorization", f"Bearer {resolve(request.auth_value)}")
    elif request.auth_type == "Basic":
        credentials = f"{resolve(request.auth_name)}:{resolve(request.auth_value)}"
        set_header("Authorization", "Basic " + base64.b64encode(credentials.encode()).decode())
    elif request.auth_type == "API key no header":
        set_header(resolve(request.auth_name), resolve(request.auth_value))
    elif request.auth_type == "API key na URL":
        key = resolve(request.auth_name)
        if not key:
            raise ValueError("Informe o nome do parâmetro da API key.")
        params.append((key, resolve(request.auth_value)))

    body = None
    types = {"JSON": "application/json", "Texto": "text/plain; charset=utf-8",
             "Formulário": "application/x-www-form-urlencoded"}
    if request.body_type in types:
        if method == "HEAD":
            raise ValueError("Selecione Nenhum no corpo para enviar HEAD.")
        body_text = request.body
        if request.body_type == "Formulário":
            body_text = urlencode([
                (resolve(name), resolve(value)) for name, value in parse_pairs(body_text, "=")
            ])
        else:
            body_text = resolve(body_text)
        body = body_text.encode()
        if not any(name.lower() == "content-type" for name, _ in headers):
            headers.append(("Content-Type", types[request.body_type]))

    for name, value in headers:
        if not TOKEN.fullmatch(name) or any(ord(char) < 32 and char != "\t" or ord(char) == 127
                                            for char in value):
            raise ValueError("Há um cabeçalho com nome ou valor inválido.")
    query = "&".join(filter(None, (parts.query, urlencode(params))))
    return PreparedRequest(method, urlunsplit(parts._replace(query=query, fragment="")), headers, body)


def pair_lines(items, joiner):
    return "\n".join(
        f"{item['key']}{joiner}{value_text(item.get('value'))}" for item in items or []
        if item.get("key") and not item.get("disabled", False) and item.get("enabled", True)
    )


def value_text(value):
    if value is None:
        return ""
    return value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)


def variables_from(items):
    return {entry["key"]: value_text(entry.get("value")) for entry in items or []
            if entry.get("key") and entry.get("enabled", True) and not entry.get("disabled", False)}


def import_postman(data):
    if not isinstance(data, dict):
        raise ValueError("Selecione um objeto JSON exportado pelo Postman.")
    if ((data.get("_postman_variable_scope") == "environment" or
         ("values" in data and "item" not in data)) and isinstance(data.get("values"), list)):
        return Environment(data.get("name") or "Ambiente importado",
                           variables_from(data["values"])), set()
    if not isinstance(data.get("item"), list):
        raise ValueError("Selecione uma coleção ou um ambiente JSON do Postman.")

    collection = Collection(data.get("info", {}).get("name") or "Coleção importada",
                            variables=variables_from(data.get("variable")))
    notes = set()

    def read_auth(auth):
        if not auth:
            return "Nenhuma", "", ""
        kind = auth.get("type")
        attributes = auth.get(kind) or []
        if isinstance(attributes, dict):
            values = {key: value_text(value) for key, value in attributes.items()}
        else:
            values = {item.get("key"): value_text(item.get("value")) for item in attributes}
        if kind == "bearer":
            return "Bearer", "", values.get("token", "")
        if kind == "basic":
            return "Basic", values.get("username", ""), values.get("password", "")
        if kind == "apikey":
            mode = "API key na URL" if values.get("in") == "query" else "API key no header"
            return mode, values.get("key", ""), values.get("value", "")
        if kind and kind != "noauth":
            notes.add(f"Autenticação {kind}")
        return "Nenhuma", "", ""

    def visit(group, folders=(), inherited_auth=None):
        if group.get("event"):
            notes.add("Scripts")
        auth = group.get("auth") or inherited_auth
        for item in group["item"]:
            name = item.get("name") or "Sem nome"
            if "item" in item:
                visit(item, (*folders, name), auth)
                continue
            request = item.get("request")
            if isinstance(request, str):
                request = {"url": request}
            if not isinstance(request, dict):
                continue
            if item.get("event"):
                notes.add("Scripts")
            url = request.get("url") or ""
            params = ""
            if isinstance(url, dict):
                raw_url = url.get("raw") or ""
                if not raw_url:
                    host = url.get("host") or ""
                    host = ".".join(host) if isinstance(host, list) else host
                    path = url.get("path") or ""
                    path = "/".join(path) if isinstance(path, list) else path
                    port = f":{url['port']}" if url.get("port") else ""
                    scheme = f"{url['protocol']}://" if url.get("protocol") else ""
                    raw_url = f"{scheme}{host}{port}/{path}" if path else f"{scheme}{host}{port}"
                if "query" in url:
                    params = pair_lines(url["query"], "=")
                    address, fragment, suffix = raw_url.partition("#")
                    raw_url = address.partition("?")[0] + fragment + suffix
                for key, value in variables_from(url.get("variable")).items():
                    raw_url = re.sub(r"/:" + re.escape(key) + r"(?=/|[?#]|$)",
                                     lambda _: "/" + value, raw_url)
                url = raw_url
            raw_headers = request.get("header", [])
            headers = raw_headers if isinstance(raw_headers, str) else pair_lines(raw_headers, ": ")
            body = request.get("body") or {}
            mode = body.get("mode")
            kind, value = "Nenhum", ""
            if not body.get("disabled"):
                if mode == "raw":
                    language = body.get("options", {}).get("raw", {}).get("language")
                    kind = "JSON" if language == "json" else "Texto"
                    value = body.get("raw") or ""
                elif mode == "urlencoded":
                    kind, value = "Formulário", pair_lines(body.get("urlencoded"), "=")
                elif mode:
                    notes.add(f"Corpo {mode}")
            auth_type, auth_name, auth_value = read_auth(request.get("auth") or auth)
            collection.requests.append(Request(
                name=name, method=request.get("method") or "GET", url=url, headers=headers,
                params=params, body_type=kind, body=value, auth_type=auth_type,
                auth_name=auth_name, auth_value=auth_value, folder=" / ".join(folders),
            ))
    visit(data)
    return collection, notes
