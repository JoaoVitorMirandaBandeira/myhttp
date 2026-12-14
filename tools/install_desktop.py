#!/usr/bin/env python3
"""Build the Rust desktop app and install its Linux menu entry for the current user."""

from io import BytesIO
import os
from pathlib import Path
from shutil import copyfileobj
import subprocess
from tempfile import NamedTemporaryFile


APP_ID = "io.github.myhttp.Prototype"
ROOT = Path(__file__).resolve().parents[1]


def desktop_value(value):
    return (
        value.replace("\\", "\\\\")
        .replace("\n", "\\n")
        .replace("\r", "\\r")
        .replace("\t", "\\t")
    )


def menu_entry(binary, icon):
    argument = "".join("\\" + char if char in '\\"$`' else char for char in str(binary))
    # GIO checks the first executable before expanding desktop-entry field codes like %%.
    command = desktop_value('/usr/bin/env "' + argument.replace("%", "%%") + '"')
    return f"""[Desktop Entry]
Type=Application
Name=myhttp
Comment=Cliente HTTP
Exec={command}
TryExec={desktop_value(str(binary))}
Icon={desktop_value(str(icon))}
Terminal=false
Categories=Development;
StartupWMClass={APP_ID}
"""


def install(source, destination, mode):
    destination.parent.mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile(dir=destination.parent, delete=False) as output:
        temporary = Path(output.name)
        try:
            copyfileobj(source, output)
            output.close()
            temporary.chmod(mode)
            temporary.replace(destination)
        finally:
            temporary.unlink(missing_ok=True)


def main():
    target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target/desktop-prototype")
    if not target.is_absolute():
        target = Path.cwd() / target
    subprocess.run(
        ["cargo", "build", "--locked", "--manifest-path", "prototypes/desktop/Cargo.toml"],
        cwd=ROOT,
        env={**os.environ, "CARGO_TARGET_DIR": str(target)},
        check=True,
    )

    home = Path.home()
    data = Path(os.environ.get("XDG_DATA_HOME") or home / ".local/share")
    if not data.is_absolute():
        data = home / ".local/share"
    binary = home / ".local/bin/myhttp"
    icon = data / "icons" / f"{APP_ID}.png"
    desktop = data / "applications" / f"{APP_ID}.desktop"
    with (target / "debug/myhttp-desktop-prototype").open("rb") as source:
        install(source, binary, 0o755)
    with (ROOT / "prototypes/desktop/assets/myhttp.png").open("rb") as source:
        install(source, icon, 0o644)
    install(BytesIO(menu_entry(binary, icon).encode("utf-8")), desktop, 0o644)
    print(f"myhttp instalado no menu de aplicativos ({desktop})")


if __name__ == "__main__":
    main()
