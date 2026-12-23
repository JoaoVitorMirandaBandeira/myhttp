#!/usr/bin/env python3
"""Gera o pacote .deb da janela Rust do myhttp, o inventário de dependências e o SHA256SUMS."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import tomllib


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = "prototypes/desktop/Cargo.toml"
ICON = "prototypes/desktop/assets/myhttp.png"
GUIDE = "docs/instalacao-linux.md"
LICENSE_FILE = "LICENSE"
LICENSE_DOCUMENT = "licencas.md"
LICENSE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")
# Código-fonte com nome parecido com o de licença (`license.rs`) não é texto de licença.
SOURCE_SUFFIXES = (".rs", ".c", ".h", ".cc", ".cpp", ".hpp", ".py", ".js", ".ts", ".go", ".java")
IGNORED_LICENSE_DIRS = ("target", "tests", "examples", "benches")
PACKAGE = "myhttp-desktop"
CRATE_BINARY = "myhttp-desktop-prototype"
# Precisa ser igual ao app_id da janela para o menu reconhecer o aplicativo aberto.
APP_ID = "io.github.myhttp.Prototype"
EM_X86_64 = 62
ARCHITECTURE = "amd64"
TRIPLE = "x86_64-unknown-linux-gnu"
MAINTAINER = (
    "JoaoVitorMirandaBandeira <JoaoVitorMirandaBandeira@users.noreply.github.com>"
)

# Bibliotecas do Ubuntu 24.04 e os pacotes que as fornecem.
SONAMES = {
    "ld-linux-x86-64.so.2": "libc6",
    "libc.so.6": "libc6",
    "libdl.so.2": "libc6",
    "libm.so.6": "libc6",
    "libpthread.so.0": "libc6",
    "librt.so.1": "libc6",
    "libutil.so.1": "libc6",
    "libgcc_s.so.1": "libgcc-s1",
    "libstdc++.so.6": "libstdc++6",
    "libxcb.so.1": "libxcb1",
    "libxcb-xkb.so.1": "libxcb-xkb1",
    "libxkbcommon.so.0": "libxkbcommon0",
    "libxkbcommon-x11.so.0": "libxkbcommon-x11-0",
    "libX11.so.6": "libx11-6",
    "libX11-xcb.so.1": "libx11-xcb1",
    "libfontconfig.so.1": "libfontconfig1",
    "libfreetype.so.6": "libfreetype6",
    "libwayland-client.so.0": "libwayland-client0",
    "libwayland-cursor.so.0": "libwayland-cursor0",
    "libwayland-egl.so.1": "libwayland-egl1",
    "libvulkan.so.1": "libvulkan1",
    "libEGL.so.1": "libegl1",
}

# Lista de docs/arquitetura-rust.md, inclusive o que é carregado dinamicamente, mais os
# certificados do sistema que o transporte lê para validar TLS.
BASE_PACKAGES = (
    "ca-certificates",
    "libc6",
    "libegl1",
    "libgcc-s1",
    "libvulkan1",
    "libwayland-client0",
    "libxcb1",
    "libxkbcommon-x11-0",
    "libxkbcommon0",
)

# Driver Vulkan e portal usado pelas janelas de abrir e salvar arquivo.
RECOMMENDS = (
    "mesa-vulkan-drivers",
    "xdg-desktop-portal",
    "xdg-desktop-portal-gtk | xdg-desktop-portal-backend",
)

DESKTOP_ENTRY = f"""[Desktop Entry]
Type=Application
Name=myhttp
Comment=Cliente HTTP
Exec=/usr/bin/{PACKAGE}
TryExec=/usr/bin/{PACKAGE}
Icon={PACKAGE}
Terminal=false
Categories=Development;
StartupWMClass={APP_ID}
"""

def copyright_text(license_text):
    return f"""myhttp

Licença do projeto: MIT.

{license_text.strip()}

As dependências Rust compiladas no executável têm licenças próprias. O arquivo
dependencias.md lista os identificadores declarados por elas. O arquivo licencas.md
reproduz os textos encontrados nas pastas dos crates e lista os crates sem arquivo
de texto, com a licença declarada.
"""


def read_version(manifest):
    return tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]["version"]


def debian_version(version):
    """Converte SemVer em versão Debian, em que a pré-versão vem antes da final."""
    match = re.fullmatch(
        r"([0-9]+\.[0-9]+\.[0-9]+)(?:-([0-9A-Za-z.-]+))?(?:\+([0-9A-Za-z.-]+))?", version
    )
    if not match:
        raise ValueError(f"versão fora do formato SemVer: {version!r}")
    result, prerelease, build = match.groups()
    if prerelease:
        result += "~" + prerelease.replace("-", ".")
    if build:
        result += "+" + build.replace("-", ".")
    return result


def read_elf(data):
    """Devolve a arquitetura e as bibliotecas NEEDED de um ELF de 64 bits."""
    if data[:6] != b"\x7fELF\x02\x01":
        raise ValueError("o binário não é um ELF de 64 bits little-endian")
    try:
        machine = struct.unpack_from("<H", data, 18)[0]
        headers = struct.unpack_from("<Q", data, 32)[0]
        header_size, header_count = struct.unpack_from("<HH", data, 54)
        loads = []
        dynamic = None
        for index in range(header_count):
            kind, _, offset, address, _, size, _, _ = struct.unpack_from(
                "<IIQQQQQQ", data, headers + index * header_size
            )
            if kind == 1:  # PT_LOAD
                loads.append((address, offset, size))
            elif kind == 2:  # PT_DYNAMIC
                dynamic = (offset, size)
        if dynamic is None:
            return machine, []

        names = []
        table = None
        for position in range(dynamic[0], dynamic[0] + dynamic[1], 16):
            tag, value = struct.unpack_from("<qQ", data, position)
            if tag == 0:  # DT_NULL
                break
            if tag == 1:  # DT_NEEDED
                names.append(value)
            elif tag == 5:  # DT_STRTAB
                table = value
        if not names:
            return machine, []

        # DT_STRTAB é um endereço virtual; o PT_LOAD que o contém dá a posição no arquivo.
        start = next(
            offset + table - address
            for address, offset, size in loads
            if table is not None and address <= table < address + size
        )
        needed = [
            data[start + name : data.index(b"\0", start + name)].decode("ascii") for name in names
        ]
        return machine, needed
    except (struct.error, StopIteration, ValueError) as error:
        raise ValueError("ELF inválido ou truncado") from error


def glibc_minimum(binary):
    versions = [
        tuple(int(part) for part in match.split(b"."))
        for match in re.findall(rb"GLIBC_([0-9]+(?:\.[0-9]+)+)\0", binary)
    ]
    return ".".join(str(part) for part in max(versions)) if versions else None


def system_dependencies(binary, needed):
    """Junta a lista base, as bibliotecas NEEDED e os nomes carregados dinamicamente."""
    unknown = sorted(set(needed) - SONAMES.keys())
    if unknown:
        raise ValueError(
            "bibliotecas sem pacote conhecido (atualize SONAMES): " + ", ".join(unknown)
        )
    packages = set(BASE_PACKAGES)
    packages.update(SONAMES[name] for name in needed)
    # Busca pelo radical: o carregamento dinâmico também usa o nome sem versão (libfoo.so).
    packages.update(
        package
        for name, package in SONAMES.items()
        if (name.partition(".so")[0] + ".so").encode() in binary
    )
    minimum = glibc_minimum(binary)
    return [
        f"libc6 (>= {minimum})" if package == "libc6" and minimum else package
        for package in sorted(packages)
    ]


def unlisted_libraries(binary):
    """Nomes de biblioteca citados no binário que não estão em SONAMES, para conferência."""
    found = {
        match.decode("ascii")
        for match in re.findall(rb"lib[A-Za-z0-9_+-]+\.so(?:\.[0-9]+)*", binary)
    }
    return sorted(
        name
        for name in found
        if not any(known == name or known.startswith(name + ".") for known in SONAMES)
    )


def declared_license(package):
    license_name = package.get("license")
    if not license_name and package.get("license_file"):
        license_name = f"arquivo {Path(package['license_file']).name} do crate"
    return license_name or "não declarada"


def reachable_packages(metadata):
    """Crates alcançados a partir do crate empacotado, sem dependências só de teste."""
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    root = metadata["resolve"]["root"]
    seen = {root}
    pending = [root]
    while pending:
        for dependency in nodes[pending.pop()]["deps"]:
            kinds = [kind["kind"] for kind in dependency["dep_kinds"]]
            if kinds and all(kind == "dev" for kind in kinds):
                continue
            if dependency["pkg"] not in seen:
                seen.add(dependency["pkg"])
                pending.append(dependency["pkg"])
    return sorted(
        (packages[identifier] for identifier in seen - {root}),
        key=lambda package: (package["name"], package["version"]),
    )


def inventory(metadata):
    """Lista (nome, versão, licença) do que é alcançado a partir do crate empacotado."""
    return [
        (package["name"], package["version"], declared_license(package))
        for package in reachable_packages(metadata)
    ]


def _has_license_name(path):
    """Se o nome é de licença, e não de código-fonte com nome parecido."""
    if path.suffix.lower() in SOURCE_SUFFIXES:
        return False
    return path.name.upper().startswith(LICENSE_PREFIXES)


def _license_files(package):
    """Arquivos de licença na pasta do crate e em subpastas imediatas, em ordem estável."""
    manifest = package.get("manifest_path")
    if not manifest:
        return []
    directory = Path(manifest).parent
    if not directory.is_dir():
        return []
    root = directory.resolve()
    found = {}

    def add(path):
        try:
            resolved = path.resolve()
            relative = resolved.relative_to(root)
        except (OSError, ValueError):
            return
        if resolved.is_file():
            found.setdefault(relative, path)

    for path in directory.iterdir():
        if _has_license_name(path):
            add(path)
    license_file = package.get("license_file")
    if license_file:
        add(directory / license_file)
    for folder_name in ("LICENSES", "licenses"):
        folder = directory / folder_name
        if folder.is_dir() and not folder.is_symlink():
            for path in folder.rglob("*"):
                if not path.is_symlink() and path.is_file():
                    add(path)
    for folder in directory.iterdir():
        if (
            folder.is_symlink()
            or not folder.is_dir()
            or folder.name in IGNORED_LICENSE_DIRS
            or folder.name in ("LICENSES", "licenses")
        ):
            continue
        for path in folder.iterdir():
            if not path.is_symlink() and _has_license_name(path):
                add(path)
    return [found[key] for key in sorted(found)]


def _license_display_name(package, path):
    root = Path(package["manifest_path"]).parent.resolve()
    return path.resolve().relative_to(root).as_posix()


def _is_explicit_license(package, path, display_name):
    if "/" not in display_name or display_name.startswith(("LICENSES/", "licenses/")):
        return True
    license_file = package.get("license_file")
    if not license_file:
        return False
    directory = Path(package["manifest_path"]).parent
    try:
        return path.resolve() == (directory / license_file).resolve()
    except OSError:
        return False


def _read_license_text(path, package, display_name, strict_utf8):
    """Texto normalizado do arquivo, ou None se uma subpasta traz algo que não é texto."""
    raw = path.read_bytes()
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as error:
        if strict_utf8:
            raise ValueError(
                f"texto de licença não é UTF-8 no crate {package['name']} "
                f"{package['version']}, arquivo {display_name}"
            ) from error
        # Subpastas de código embutido podem trazer texto legado (UTF-16 com BOM ou cp1252)
        # ou binários com nome parecido; decodifica o que for legível e ignora o resto.
        encoding = "utf-16" if raw.startswith((b"\xff\xfe", b"\xfe\xff")) else "cp1252"
        try:
            text = raw.decode(encoding)
        except UnicodeDecodeError:
            return None
    if not strict_utf8 and any(
        (ord(ch) < 32 and ch not in "\t\n\r\f") or ord(ch) == 127 for ch in text
    ):
        return None
    text = _normalize_license_text(text)
    return text if strict_utf8 else text or None


def _normalize_license_text(text):
    return text.replace("\r\n", "\n").replace("\r", "\n").strip()


def _source_url(package):
    return (
        package.get("repository")
        or f"https://crates.io/crates/{package['name']}/{package['version']}"
    )


def _needs_source(package):
    return "MPL" in (package.get("license") or "").upper()


def _source_note(package):
    if not _needs_source(package):
        return ""
    return f" — código-fonte: {_source_url(package)}"


def render_license_texts(metadata):
    """Monta os textos das licenças das dependências, sem repetir texto igual."""
    groups = {}
    missing = []
    # Crates cujo texto vem só de subpasta: o próprio crate não tem arquivo de licença.
    embedded = set()
    for package in reachable_packages(metadata):
        key = (package["name"], package["version"])
        own_text = False
        for path in _license_files(package):
            display_name = _license_display_name(package, path)
            strict_utf8 = _is_explicit_license(package, path, display_name)
            text = _read_license_text(path, package, display_name, strict_utf8)
            if text is None:
                if not strict_utf8:
                    print(
                        f"aviso: texto de subpasta descartado no crate {key[0]} {key[1]}, "
                        f"arquivo {display_name}: sem texto legível",
                        file=sys.stderr,
                    )
                continue
            if strict_utf8:
                own_text = True
            else:
                embedded.add(key)
            refs = groups.setdefault(text, {})
            entry = refs.setdefault(key, {"package": package, "files": set()})
            entry["files"].add(display_name)
        if not own_text and package.get("source") is not None:
            missing.append(package)

    ordered_groups = sorted(
        groups.items(),
        key=lambda item: (min(item[1]), item[0]),
    )
    lines = [
        "# Textos das licenças das dependências",
        "",
        "Dependências normais e de compilação para Linux x86-64, segundo o `cargo metadata`.",
        "Cada texto aparece uma vez, agrupado pelos crates que o usam.",
        "",
        "## Textos das licenças",
        "",
    ]
    if not ordered_groups:
        lines += ["Nenhum crate traz arquivo de texto de licença.", ""]
    for index, (text, refs) in enumerate(ordered_groups, start=1):
        lines += [f"### Texto {index}", "", "Aplica-se a:", ""]
        for (name, version), entry in sorted(refs.items()):
            files = ", ".join(f"`{file_name}`" for file_name in sorted(entry["files"]))
            lines.append(
                f"- `{name}` {version} ({files}){_source_note(entry['package'])}"
            )
        lines += ["", "````text", text, "````", ""]

    lines += ["## Crates sem arquivo de texto", ""]
    if missing:
        lines += [
            "A licença indicada é apenas a declarada no `cargo metadata`; o texto não é",
            "reproduzido aqui.",
            "",
        ]
        for package in missing:
            embedded_note = (
                " (textos de subpastas aparecem acima)"
                if (package["name"], package["version"]) in embedded
                else ""
            )
            lines.append(
                f"- `{package['name']}` {package['version']} — licença declarada: "
                f"{declared_license(package)}{embedded_note}{_source_note(package)}"
            )
    else:
        lines.append("Nenhum crate ficou sem arquivo de texto de licença.")
    return "\n".join(lines) + "\n"


def render_inventory(entries, depends):
    lines = [
        "# Inventário de dependências",
        "",
        "## Pacotes do Ubuntu",
        "",
        "Instalados pelo apt. A licença de cada um está em `/usr/share/doc/<pacote>/copyright`.",
        "",
        *(f"- `{dependency}`" for dependency in depends),
        "",
        "## Crates Rust",
        "",
        "Dependências normais e de compilação para Linux x86-64, segundo o `cargo metadata`.",
        "",
        "| Crate | Versão | Licença |",
        "| --- | --- | --- |",
        *(
            f"| {name} | {version} | {license_name.replace('|', '/')} |"
            for name, version, license_name in entries
        ),
    ]
    return "\n".join(lines) + "\n"


def control(version, depends, installed_size):
    return f"""Package: {PACKAGE}
Version: {version}
Architecture: {ARCHITECTURE}
Maintainer: {MAINTAINER}
Installed-Size: {installed_size}
Depends: {", ".join(depends)}
Recommends: {", ".join(RECOMMENDS)}
Section: net
Priority: optional
Description: cliente HTTP de desktop (protótipo em Rust)
 Janela do myhttp para criar, enviar e inspecionar requisições HTTP.
"""


def package_files(binary, version, depends, inventory_text, license_document, root):
    """Monta o conteúdo do pacote como {caminho: (bytes, permissão)}."""
    documents = f"usr/share/doc/{PACKAGE}"
    copyright = copyright_text((root / LICENSE_FILE).read_text(encoding="utf-8"))
    files = {
        f"usr/bin/{PACKAGE}": (binary, 0o755),
        f"usr/share/applications/{PACKAGE}.desktop": (DESKTOP_ENTRY.encode("utf-8"), 0o644),
        f"usr/share/pixmaps/{PACKAGE}.png": ((root / ICON).read_bytes(), 0o644),
        f"{documents}/copyright": (copyright.encode("utf-8"), 0o644),
        f"{documents}/dependencias.md": (inventory_text.encode("utf-8"), 0o644),
        f"{documents}/{LICENSE_DOCUMENT}": (license_document.encode("utf-8"), 0o644),
        f"{documents}/instalacao-linux.md": ((root / GUIDE).read_bytes(), 0o644),
    }
    checksums = "".join(
        f"{hashlib.md5(content, usedforsecurity=False).hexdigest()}  {name}\n"
        for name, (content, _) in sorted(files.items())
    )
    directories = {parent for name in files for parent in Path(name).parents if parent.name}
    installed_size = sum((len(content) + 1023) // 1024 for content, _ in files.values())
    installed_size += len(directories)
    files["DEBIAN/control"] = (control(version, depends, installed_size).encode("utf-8"), 0o644)
    files["DEBIAN/md5sums"] = (checksums.encode("utf-8"), 0o644)
    return files


def write_tree(stage, files, epoch):
    """Grava a árvore com permissões e datas fixas, sem depender do umask."""
    directories = {stage}
    for name, (content, mode) in files.items():
        path = stage / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        path.chmod(mode)
        os.utime(path, (epoch, epoch))
        directories.update(parent for parent in path.parents if stage in parent.parents)
    for directory in directories:
        directory.chmod(0o755)
        os.utime(directory, (epoch, epoch))


def write_checksums(directory, paths):
    lines = "".join(
        f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"
        for path in sorted(paths)
    )
    (directory / "SHA256SUMS").write_text(lines, encoding="utf-8")


def build_package(binary, version, metadata, epoch, output_dir, root=ROOT):
    machine, needed = read_elf(binary)
    if machine != EM_X86_64:
        raise ValueError("só há pacote para x86-64 (amd64)")
    version = debian_version(version)
    depends = system_dependencies(binary, needed)
    inventory_text = render_inventory(inventory(metadata), depends)
    license_document = render_license_texts(metadata)
    files = package_files(binary, version, depends, inventory_text, license_document, root)

    output_dir.mkdir(parents=True, exist_ok=True)
    stem = f"{PACKAGE}_{version}_{ARCHITECTURE}"
    package = output_dir / f"{stem}.deb"
    report = output_dir / f"{stem}.dependencias.md"
    with TemporaryDirectory() as temporary:
        stage = Path(temporary) / "root"
        write_tree(stage, files, epoch)
        subprocess.run(
            [
                "dpkg-deb",
                "--root-owner-group",
                "-Zxz",
                "--threads-max=1",
                "--build",
                str(stage),
                str(package),
            ],
            env={**os.environ, "SOURCE_DATE_EPOCH": str(epoch)},
            check=True,
        )
    report.write_text(inventory_text, encoding="utf-8")
    write_checksums(output_dir, [package, report])
    return package


def source_date_epoch():
    value = os.environ.get("SOURCE_DATE_EPOCH")
    if not value:
        result = subprocess.run(
            ["git", "log", "-1", "--format=%ct"], cwd=ROOT, capture_output=True, text=True
        )
        value = result.stdout.strip() if result.returncode == 0 else ""
    if not re.fullmatch(r"[0-9]+", value):
        raise ValueError("defina SOURCE_DATE_EPOCH (segundos) ou gere a partir de um clone git")
    return int(value)


def build_release():
    target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target/desktop-prototype")
    if not target.is_absolute():
        target = Path.cwd() / target
    subprocess.run(
        ["cargo", "build", "--release", "--locked", "--manifest-path", MANIFEST],
        cwd=ROOT,
        env={
            **os.environ,
            "CARGO_TARGET_DIR": str(target),
            "CARGO_PROFILE_RELEASE_STRIP": "symbols",
        },
        check=True,
    )
    return target / "release" / CRATE_BINARY


def cargo_metadata():
    result = subprocess.run(
        [
            "cargo",
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            TRIPLE,
            "--manifest-path",
            MANIFEST,
        ],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        check=True,
    )
    return json.loads(result.stdout)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, help="usa um binário já compilado em release")
    parser.add_argument("--output-dir", type=Path, default=ROOT / "target/package")
    arguments = parser.parse_args()
    try:
        epoch = source_date_epoch()
        binary = (arguments.binary or build_release()).read_bytes()
        package = build_package(
            binary,
            read_version(ROOT / MANIFEST),
            cargo_metadata(),
            epoch,
            arguments.output_dir,
        )
    except ValueError as error:
        raise SystemExit(f"erro: {error}") from error
    unlisted = unlisted_libraries(binary)
    if unlisted:
        print("aviso: confira estas bibliotecas citadas no binário: " + ", ".join(unlisted))
    print(f"pacote gerado em {package}")


if __name__ == "__main__":
    main()
