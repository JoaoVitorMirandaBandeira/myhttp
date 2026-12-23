import contextlib
import hashlib
import io
import os
from pathlib import Path
from shutil import which
import struct
import subprocess
from tempfile import TemporaryDirectory
import unittest

from tools.package_deb import (
    DESKTOP_ENTRY,
    MANIFEST,
    ROOT,
    _license_files,
    build_package,
    control,
    debian_version,
    inventory,
    read_elf,
    read_version,
    render_inventory,
    render_license_texts,
    system_dependencies,
    unlisted_libraries,
)


def fake_elf(needed, extra=b"", machine=62):
    """ELF mínimo, só com o necessário para declarar as bibliotecas NEEDED."""
    base = 0x400000
    strings = b"\0"
    entries = []
    for name in needed:
        entries.append((1, len(strings)))
        strings += name.encode("ascii") + b"\0"
    dynamic_offset = 64 + 2 * 56
    dynamic_size = 16 * (len(needed) + 2)
    table_offset = dynamic_offset + dynamic_size
    entries += [(5, base + table_offset), (0, 0)]
    total = table_offset + len(strings) + len(extra)

    header = b"\x7fELF\x02\x01\x01" + bytes(9)
    header += struct.pack("<HHIQQQIHHHHHH", 2, machine, 1, 0, 64, 0, 0, 64, 56, 2, 0, 0, 0)
    load = struct.pack("<IIQQQQQQ", 1, 5, 0, base, base, total, total, 0x1000)
    address = base + dynamic_offset
    dynamic = struct.pack(
        "<IIQQQQQQ", 2, 6, dynamic_offset, address, address, dynamic_size, dynamic_size, 8
    )
    table = b"".join(struct.pack("<qQ", tag, value) for tag, value in entries)
    return header + load + dynamic + table + strings + extra


def crate(
    name,
    version="1.0.0",
    license_name="MIT",
    license_file=None,
    source="registry+https://github.com/rust-lang/crates.io-index",
):
    return {
        "id": name,
        "name": name,
        "version": version,
        "license": license_name,
        "license_file": license_file,
        "source": source,
    }


def node(name, *dependencies):
    return {
        "id": name,
        "deps": [
            {"pkg": package, "dep_kinds": [{"kind": kind} for kind in kinds]}
            for package, kinds in dependencies
        ],
    }


METADATA = {
    "packages": [
        crate("app"),
        crate("usada", "2.0.0", "MIT OR Apache-2.0"),
        crate("transitiva", license_name=None, license_file="../textos/LICENCA.txt"),
        crate("compilacao", license_name=None),
        crate("so-de-teste"),
        crate("outra-plataforma"),
    ],
    "resolve": {
        "root": "app",
        "nodes": [
            node("app", ("usada", [None]), ("so-de-teste", ["dev"])),
            node("usada", ("transitiva", [None, "dev"]), ("compilacao", ["build"])),
            node("transitiva"),
            node("compilacao"),
            node("so-de-teste"),
        ],
    },
}


class VersionTests(unittest.TestCase):
    def test_converts_semver_to_debian(self):
        self.assertEqual(debian_version("0.1.0"), "0.1.0")
        self.assertEqual(debian_version("1.0.0-rc.1"), "1.0.0~rc.1")
        self.assertEqual(debian_version("1.0.0-alpha-2+build-7"), "1.0.0~alpha.2+build.7")

    def test_rejects_invalid_version(self):
        for version in ("1.0", "v1.0.0", "1.0.0\nDepends: x"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                debian_version(version)

    def test_reads_desktop_crate_version(self):
        self.assertRegex(debian_version(read_version(ROOT / MANIFEST)), r"^[0-9]+\.")


class MetadataTests(unittest.TestCase):
    def test_desktop_entry_uses_packaged_command_and_icon(self):
        lines = DESKTOP_ENTRY.splitlines()
        self.assertIn("Exec=/usr/bin/myhttp-desktop", lines)
        self.assertIn("Icon=myhttp-desktop", lines)
        self.assertIn("StartupWMClass=io.github.myhttp.Prototype", lines)

    def test_control_fields(self):
        lines = control("0.1.0", ["libc6 (>= 2.39)", "libxcb1"], 42).splitlines()
        self.assertIn("Package: myhttp-desktop", lines)
        self.assertIn("Version: 0.1.0", lines)
        self.assertIn("Architecture: amd64", lines)
        self.assertIn("Installed-Size: 42", lines)
        self.assertIn("Depends: libc6 (>= 2.39), libxcb1", lines)


class BinaryTests(unittest.TestCase):
    def test_reads_needed_libraries(self):
        needed = ["libxcb.so.1", "libc.so.6"]
        self.assertEqual(read_elf(fake_elf(needed)), (62, needed))

    def test_reads_system_binary(self):
        binary = Path("/bin/true").read_bytes()
        self.assertIn("libc.so.6", read_elf(binary)[1])

    def test_rejects_non_elf_and_truncated_files(self):
        for data in (b"#!/bin/sh\n", fake_elf(["libc.so.6"])[:100]):
            with self.subTest(data=data[:4]), self.assertRaises(ValueError):
                read_elf(data)

    def test_rejects_unknown_needed_library(self):
        with self.assertRaisesRegex(ValueError, "libsurpresa.so.3"):
            system_dependencies(b"", ["libc.so.6", "libsurpresa.so.3"])

    def test_adds_needed_dynamic_and_glibc_requirements(self):
        binary = b"\0GLIBC_2.2.5\0GLIBC_2.39\0GLIBC_2.4\0libwayland-cursor.so.0"
        depends = system_dependencies(binary, ["libfontconfig.so.1"])
        for package in ("libfontconfig1", "libwayland-cursor0", "libvulkan1", "libegl1"):
            self.assertIn(package, depends)
        self.assertIn("libc6 (>= 2.39)", depends)
        self.assertNotIn("libc6", depends)

    def test_detects_unversioned_dynamic_name(self):
        self.assertIn("libwayland-egl1", system_dependencies(b"libwayland-egl.so\0", []))

    def test_reports_unlisted_library_names(self):
        binary = b"libvulkan.so\0libvulkan.so.1\0libnova.so.2\0"
        self.assertEqual(unlisted_libraries(binary), ["libnova.so.2"])


class InventoryTests(unittest.TestCase):
    def test_lists_reachable_crates_without_dev_only(self):
        self.assertEqual(
            inventory(METADATA),
            [
                ("compilacao", "1.0.0", "não declarada"),
                ("transitiva", "1.0.0", "arquivo LICENCA.txt do crate"),
                ("usada", "2.0.0", "MIT OR Apache-2.0"),
            ],
        )

    def test_renders_table(self):
        text = render_inventory(inventory(METADATA), ["libxcb1"])
        self.assertIn("| usada | 2.0.0 | MIT OR Apache-2.0 |", text)
        self.assertIn("- `libxcb1`", text)
        self.assertNotIn("../", text)


def license_metadata(root, packages):
    return {
        "packages": [crate("app"), *packages],
        "resolve": {
            "root": "app",
            "nodes": [
                node("app", *((package["id"], [None]) for package in packages)),
                *(node(package["id"]) for package in packages),
            ],
        },
    }


def crate_with_manifest(
    root, name, version="1.0.0", license_name="MIT", repository=None, license_file=None
):
    package = crate(name, version, license_name, license_file)
    directory = Path(root) / name
    directory.mkdir(parents=True, exist_ok=True)
    package["manifest_path"] = str(directory / "Cargo.toml")
    if repository is not None:
        package["repository"] = repository
    return package


class LicenseTextTests(unittest.TestCase):
    def test_groups_repeated_text_and_names_crates(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            alpha = crate_with_manifest(root, "alpha")
            beta = crate_with_manifest(root, "beta")
            gamma = crate_with_manifest(root, "gamma")
            repeated = "Licença repetida para teste.\n"
            (root / "alpha" / "LICENSE-MIT").write_text(repeated, encoding="utf-8")
            (root / "beta" / "LICENSE").write_text(repeated, encoding="utf-8")
            (root / "gamma" / "COPYING").write_text("Outro texto.\n", encoding="utf-8")
            text = render_license_texts(license_metadata(root, [alpha, beta, gamma]))
            self.assertEqual(text.count("Licença repetida para teste."), 1)
            self.assertIn("- `alpha` 1.0.0 (`LICENSE-MIT`)", text)
            self.assertIn("- `beta` 1.0.0 (`LICENSE`)", text)
            self.assertIn("Outro texto.", text)

    def test_lists_crate_without_text_and_mpl_source(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            sem_texto = crate_with_manifest(root, "sem-texto", license_name="Apache-2.0")
            option_ext = crate_with_manifest(
                root,
                "option-ext",
                "0.2.0",
                "MPL-2.0",
                repository="https://github.com/soc/option-ext.git",
            )
            (root / "option-ext" / "LICENSE.txt").write_text(
                "Mozilla Public License.\n", encoding="utf-8"
            )
            metadata = license_metadata(root, [sem_texto, option_ext])
            text = render_license_texts(metadata)
            self.assertIn("Crates sem arquivo de texto", text)
            self.assertIn(
                "- `sem-texto` 1.0.0 — licença declarada: Apache-2.0", text
            )
            self.assertIn("https://github.com/soc/option-ext.git", text)

            option_ext.pop("repository")
            fallback = render_license_texts(metadata)
            self.assertIn("https://crates.io/crates/option-ext/0.2.0", fallback)
            self.assertNotIn("https://crates.io/crates/sem-texto/", fallback)

    def test_order_is_stable(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            first = crate_with_manifest(root, "zebra")
            second = crate_with_manifest(root, "alfa")
            (root / "zebra" / "LICENSE").write_text("Texto Z.\n", encoding="utf-8")
            (root / "alfa" / "LICENSE").write_text("Texto A.\n", encoding="utf-8")
            normal = render_license_texts(license_metadata(root, [first, second]))
            reversed_metadata = license_metadata(root, [second, first])
            self.assertEqual(normal, render_license_texts(reversed_metadata))
            self.assertLess(normal.index("`alfa`"), normal.index("`zebra`"))

    def test_output_has_no_local_path(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "local")
            file_path = root / "local" / "LICENCE.txt"
            file_path.write_text("Texto local.\n", encoding="utf-8")
            text = render_license_texts(license_metadata(root, [package]))
            self.assertNotIn(str(root), text)
            self.assertNotIn(str(file_path.parent), text)
            self.assertIn("`LICENCE.txt`", text)

    def test_includes_license_file_copyright_and_licenses_folder_without_repeats(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "extra", license_file="LICENSE")
            directory_crate = root / "extra"
            repeated = "Texto repetido.\n"
            (directory_crate / "LICENSE").write_text(repeated, encoding="utf-8")
            (directory_crate / "COPYRIGHT-extra").write_text("Direitos.\n", encoding="utf-8")
            (directory_crate / "LICENSES").mkdir()
            (directory_crate / "LICENSES" / "MIT.txt").write_text(
                "Licença extra.\n", encoding="utf-8"
            )
            text = render_license_texts(license_metadata(root, [package]))
            self.assertEqual(text.count("Texto repetido."), 1)
            self.assertEqual(text.count("`LICENSE`"), 1)
            self.assertIn("Direitos.", text)
            self.assertIn("Licença extra.", text)

    def test_ignores_license_file_outside_crate(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "externo", license_file="../fora.txt")
            (root / "fora.txt").write_text("Fora do crate.\n", encoding="utf-8")
            text = render_license_texts(license_metadata(root, [package]))
            self.assertNotIn("Fora do crate.", text)
            self.assertIn("- `externo` 1.0.0", text)

    def test_skips_local_path_crate_in_missing_list(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "local")
            package["source"] = None
            text = render_license_texts(license_metadata(root, [package]))
            self.assertNotIn("- `local`", text)
            self.assertIn("Nenhum crate ficou sem arquivo de texto de licença.", text)

    def test_non_utf8_license_error_names_crate_and_file(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "binario")
            (root / "binario" / "LICENSE").write_bytes(b"\xff\xfe")
            with self.assertRaises(ValueError) as context:
                render_license_texts(license_metadata(root, [package]))
            self.assertIn("binario", str(context.exception))
            self.assertIn("LICENSE", str(context.exception))

    def test_includes_embedded_subfolder_license_with_relative_name(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "rquickjs-sys", "0.15.0")
            crate_dir = root / "rquickjs-sys"
            (crate_dir / "LICENSE").write_text("Licença do wrapper.\n", encoding="utf-8")
            (crate_dir / "quickjs").mkdir()
            (crate_dir / "quickjs" / "LICENSE").write_text(
                "Copyright (c) 2017-2026 Fabrice Bellard\n", encoding="utf-8"
            )
            (crate_dir / "quickjs" / "profundo").mkdir()
            (crate_dir / "quickjs" / "profundo" / "LICENSE").write_text(
                "Não deve entrar.\n", encoding="utf-8"
            )
            (crate_dir / "duplicada").mkdir()
            (crate_dir / "duplicada" / "LICENSE").write_text(
                "Licença do wrapper.\n", encoding="utf-8"
            )

            text = render_license_texts(license_metadata(root, [package]))
            self.assertIn("- `rquickjs-sys` 0.15.0 (`quickjs/LICENSE`)", text)
            self.assertIn("Copyright (c) 2017-2026 Fabrice Bellard", text)
            self.assertIn("- `rquickjs-sys` 0.15.0 (`LICENSE`, `duplicada/LICENSE`)", text)
            self.assertEqual(text.count("Licença do wrapper."), 1)
            self.assertNotIn("Não deve entrar.", text)
            self.assertNotIn(str(root), text)

    def test_ignores_excluded_subfolders_and_symlinks(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "embutido")
            crate_dir = root / "embutido"
            for folder in ("target", "tests", "examples", "benches"):
                (crate_dir / folder).mkdir()
                (crate_dir / folder / "LICENSE").write_text(
                    f"Ignorado em {folder}.\n", encoding="utf-8"
                )
            (crate_dir / "quickjs").mkdir()
            real_license = crate_dir / "quickjs" / "LICENSE"
            real_license.write_text("Licença do QuickJS.\n", encoding="utf-8")
            (crate_dir / "atalho").symlink_to(crate_dir / "quickjs")
            (crate_dir / "linkado").mkdir()
            (crate_dir / "linkado" / "LICENSE").symlink_to(real_license)
            fora = root / "fora.txt"
            fora.write_text("Fora do crate.\n", encoding="utf-8")
            (crate_dir / "linkado" / "COPYING").symlink_to(fora)

            text = render_license_texts(license_metadata(root, [package]))
            self.assertIn("`quickjs/LICENSE`", text)
            self.assertIn("Licença do QuickJS.", text)
            for folder in ("target", "tests", "examples", "benches"):
                self.assertNotIn(f"Ignorado em {folder}.", text)
            self.assertNotIn("atalho/LICENSE", text)
            self.assertNotIn("linkado/LICENSE", text)
            self.assertNotIn("Fora do crate.", text)

    def test_embedded_subfolder_order_is_stable(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "multi")
            crate_dir = root / "multi"
            for folder in ("zeta", "quickjs", "alfa"):
                (crate_dir / folder).mkdir()
                (crate_dir / folder / "LICENSE").write_text(
                    f"Texto de {folder}.\n", encoding="utf-8"
                )

            files = _license_files(package)
            relative = [path.relative_to(crate_dir).as_posix() for path in files]
            self.assertEqual(relative, ["alfa/LICENSE", "quickjs/LICENSE", "zeta/LICENSE"])

            second = crate_with_manifest(root, "outro")
            (root / "outro" / "LICENSE").write_text("Texto de outro.\n", encoding="utf-8")
            normal = render_license_texts(license_metadata(root, [package, second]))
            reversed_order = render_license_texts(license_metadata(root, [second, package]))
            self.assertEqual(normal, reversed_order)
            self.assertLess(normal.index("`alfa/LICENSE`"), normal.index("`quickjs/LICENSE`"))
            self.assertLess(normal.index("`quickjs/LICENSE`"), normal.index("`zeta/LICENSE`"))

    def test_non_utf8_in_subfolder_does_not_break_packaging(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            legado = crate_with_manifest(root, "legado")
            (root / "legado" / "clib").mkdir()
            (root / "legado" / "clib" / "LICENSE").write_bytes(
                b"Copyright \xa9 2020 Autor.\n"
            )
            binario = crate_with_manifest(root, "so-binario")
            (root / "so-binario" / "assets").mkdir()
            (root / "so-binario" / "assets" / "LICENSE.png").write_bytes(
                b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"
            )
            (root / "so-binario" / "assets" / "NOTICE").write_bytes(b"\xff\xfe")

            text = render_license_texts(license_metadata(root, [legado, binario]))
            self.assertIn("- `legado` 1.0.0 (`clib/LICENSE`)", text)
            self.assertIn("Copyright © 2020 Autor.", text)
            self.assertNotIn("IHDR", text)
            self.assertIn("- `so-binario` 1.0.0 — licença declarada: MIT", text)
            # UTF-16 com BOM e binários descartados não entram no documento, nem como texto.
            self.assertNotIn("assets/NOTICE", text)
            self.assertNotIn("assets/LICENSE.png", text)
            self.assertNotIn("ÿþ", text)

    def test_source_file_with_license_name_is_not_license_text(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "codigo")
            (root / "codigo" / "src").mkdir()
            (root / "codigo" / "src" / "license.rs").write_text(
                "fn main() {}\n", encoding="utf-8"
            )
            text = render_license_texts(license_metadata(root, [package]))
            self.assertNotIn("fn main()", text)
            self.assertNotIn("`src/license.rs`", text)
            self.assertIn("- `codigo` 1.0.0 — licença declarada: MIT", text)

    def test_crate_with_license_only_in_subfolder_is_still_without_own_file(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "embutido")
            (root / "embutido" / "quickjs").mkdir()
            (root / "embutido" / "quickjs" / "LICENSE").write_text(
                "Licença do QuickJS.\n", encoding="utf-8"
            )
            text = render_license_texts(license_metadata(root, [package]))
            self.assertIn("Licença do QuickJS.", text)
            self.assertIn("- `embutido` 1.0.0 (`quickjs/LICENSE`)", text)
            self.assertIn(
                "- `embutido` 1.0.0 — licença declarada: MIT "
                "(textos de subpastas aparecem acima)",
                text,
            )

    def test_subfolder_license_file_must_be_utf8(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "estrito", license_file="quickjs/LICENSE")
            (root / "estrito" / "quickjs").mkdir()
            (root / "estrito" / "quickjs" / "LICENSE").write_bytes(b"Licen\xe7a\n")
            with self.assertRaises(ValueError) as context:
                render_license_texts(license_metadata(root, [package]))
            self.assertIn("quickjs/LICENSE", str(context.exception))

    def test_discarded_subfolder_text_is_reported_on_stderr(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            package = crate_with_manifest(root, "embutido")
            (root / "embutido" / "quickjs").mkdir()
            (root / "embutido" / "quickjs" / "LICENSE").write_bytes(b"\x89PNG\r\n\x1a\n")
            (root / "embutido" / "alfa").mkdir()
            (root / "embutido" / "alfa" / "LICENSE").write_text(
                "Texto aproveitado.\n", encoding="utf-8"
            )
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                text = render_license_texts(license_metadata(root, [package]))
            self.assertIn(
                "aviso: texto de subpasta descartado no crate embutido 1.0.0, "
                "arquivo quickjs/LICENSE",
                stderr.getvalue(),
            )
            self.assertNotIn("alfa/LICENSE", stderr.getvalue())
            self.assertIn("Texto aproveitado.", text)


@unittest.skipUnless(which("dpkg-deb"), "dpkg-deb ausente")
class PackageTests(unittest.TestCase):
    def build(self, directory, umask):
        previous = os.umask(umask)
        try:
            return build_package(
                fake_elf(["libc.so.6"]), "0.1.0", METADATA, 1_700_000_000, Path(directory)
            )
        finally:
            os.umask(previous)

    def test_same_input_produces_same_bytes(self):
        with TemporaryDirectory() as first, TemporaryDirectory() as second:
            one = self.build(first, 0o022)
            two = self.build(second, 0o077)
            self.assertEqual(one.name, "myhttp-desktop_0.1.0_amd64.deb")
            self.assertEqual(one.read_bytes(), two.read_bytes())
            self.assertEqual(
                (Path(first) / "SHA256SUMS").read_bytes(),
                (Path(second) / "SHA256SUMS").read_bytes(),
            )

    def test_checksums_use_file_names(self):
        with TemporaryDirectory() as directory:
            self.build(directory, 0o022)
            lines = (Path(directory) / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
            names = []
            for line in lines:
                digest, name = line.split("  ")
                content = (Path(directory) / name).read_bytes()
                self.assertEqual(digest, hashlib.sha256(content).hexdigest())
                names.append(name)
            self.assertEqual(
                names,
                [
                    "myhttp-desktop_0.1.0_amd64.deb",
                    "myhttp-desktop_0.1.0_amd64.dependencias.md",
                ],
            )

    def test_contents_owner_modes_and_no_maintainer_scripts(self):
        with TemporaryDirectory() as directory:
            package = self.build(directory, 0o077)
            listing = subprocess.run(
                ["dpkg-deb", "--contents", str(package)],
                capture_output=True,
                text=True,
                check=True,
            ).stdout.splitlines()
            entries = {}
            for line in listing:
                fields = line.split()
                entries[fields[-1]] = (fields[0], fields[1])
            self.assertEqual(entries["./"], ("drwxr-xr-x", "root/root"))
            self.assertEqual(entries["./usr/bin/myhttp-desktop"], ("-rwxr-xr-x", "root/root"))
            for name in (
                "./usr/share/applications/myhttp-desktop.desktop",
                "./usr/share/pixmaps/myhttp-desktop.png",
                "./usr/share/doc/myhttp-desktop/copyright",
                "./usr/share/doc/myhttp-desktop/dependencias.md",
                "./usr/share/doc/myhttp-desktop/licencas.md",
                "./usr/share/doc/myhttp-desktop/instalacao-linux.md",
            ):
                self.assertEqual(entries[name], ("-rw-r--r--", "root/root"))

            scripts = Path(directory) / "controle"
            subprocess.run(["dpkg-deb", "--control", str(package), str(scripts)], check=True)
            self.assertEqual(sorted(path.name for path in scripts.iterdir()), ["control", "md5sums"])

    def test_copyright_contains_project_license(self):
        with TemporaryDirectory() as directory:
            package = self.build(directory, 0o022)
            extracted = Path(directory) / "extraido"
            subprocess.run(["dpkg-deb", "-x", str(package), str(extracted)], check=True)
            copyright = (
                extracted / "usr/share/doc/myhttp-desktop/copyright"
            ).read_text(encoding="utf-8")
            self.assertIn((ROOT / "LICENSE").read_text(encoding="utf-8").strip(), copyright)


if __name__ == "__main__":
    unittest.main()
