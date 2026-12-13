import argparse
import sys

from . import __version__


def main():
    parser = argparse.ArgumentParser(description="myhttp, cliente HTTP para Linux")
    parser.add_argument("--version", action="version", version=f"myhttp {__version__}")
    parser.parse_args()
    try:
        from .window import Application, Gdk, Gtk
    except (ImportError, ValueError) as error:
        print(f"myhttp precisa do GTK 4 e do PyGObject. {error}", file=sys.stderr)
        return 1
    if not Gtk.init_check() or Gdk.Display.get_default() is None:
        print("myhttp não conseguiu conectar à sessão gráfica.", file=sys.stderr)
        return 1
    return Application().run([])


if __name__ == "__main__":
    raise SystemExit(main())
