#!/usr/bin/env python3
"""Mede tempo p50/p95 e pico de RSS do myhttp-engine em workspaces v2."""

import argparse
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

DEFAULT_SIZES = (100, 1000, 10000)
DEFAULT_RUNS = 10
GNU_TIME = Path("/usr/bin/time")


def require_gnu_time():
    if not GNU_TIME.is_file() or not os.access(GNU_TIME, os.X_OK):
        raise RuntimeError(
            "GNU time não encontrado em /usr/bin/time. Instale o pacote `time` "
            "(Ubuntu: sudo apt-get install -y time) para medir o pico de RSS."
        )


def percentile(samples, fraction):
    """Percentil por interpolação linear entre amostras ordenadas."""
    if not samples:
        raise ValueError("A lista de amostras não pode ser vazia.")
    if not 0 <= fraction <= 1:
        raise ValueError("O percentil deve estar entre 0 e 1.")
    ordered = sorted(samples)
    position = (len(ordered) - 1) * fraction
    lower = int(position)
    upper = min(lower + 1, len(ordered) - 1)
    weight = position - lower
    return ordered[lower] + (ordered[upper] - ordered[lower]) * weight


def summarize_times(samples_ms):
    return {
        "p50_ms": percentile(samples_ms, 0.5),
        "p95_ms": percentile(samples_ms, 0.95),
    }


def make_workspace(request_count):
    requests = [
        {
            "id": f"bench-{index:05d}",
            "name": f"Requisição {index + 1}",
            "method": "GET",
            "url": f"http://127.0.0.1:9/items/{index + 1}",
            "headers": "Accept: application/json",
            "params": "",
            "body_type": "Nenhum",
            "body": "",
            "auth_type": "Nenhuma",
            "auth_name": "",
            "auth_value": "",
            "folder": f"Pasta {index % 10}",
        }
        for index in range(request_count)
    ]
    return {
        "version": 2,
        "active_environment": "",
        "environments": [],
        "collections": [
            {
                "id": "benchmark",
                "name": "Benchmark sintético",
                "variables": {},
                "requests": requests,
            }
        ],
    }


def run_timed(binary, arguments):
    argv = [str(binary), *arguments]
    devnull = os.open(os.devnull, os.O_WRONLY)
    try:
        started = time.perf_counter()
        pid = os.posix_spawn(
            str(binary),
            argv,
            os.environ,
            file_actions=[
                (os.POSIX_SPAWN_DUP2, devnull, 1),
                (os.POSIX_SPAWN_DUP2, devnull, 2),
            ],
        )
        _, status, _ = os.wait4(pid, 0)
        elapsed_ms = (time.perf_counter() - started) * 1000
    finally:
        os.close(devnull)

    exit_code = os.waitstatus_to_exitcode(status)
    if exit_code != 0:
        diagnostic = subprocess.run(
            argv, capture_output=True, text=True, check=False
        )
        raise RuntimeError(
            f"Comando {' '.join(arguments)} saiu com código {exit_code}: "
            f"{diagnostic.stderr.strip()}"
        )
    return elapsed_ms


def measure_peak_rss_kib(binary, arguments):
    require_gnu_time()
    with tempfile.TemporaryDirectory(prefix="myhttp-rss-") as directory:
        report = Path(directory) / "rss.txt"
        argv = [
            str(GNU_TIME),
            "-f",
            "%M",
            "-o",
            str(report),
            "--",
            str(binary),
            *arguments,
        ]
        devnull = os.open(os.devnull, os.O_WRONLY)
        try:
            pid = os.posix_spawn(
                str(GNU_TIME),
                argv,
                os.environ,
                file_actions=[
                    (os.POSIX_SPAWN_DUP2, devnull, 1),
                    (os.POSIX_SPAWN_DUP2, devnull, 2),
                ],
            )
            _, status, _ = os.wait4(pid, 0)
        finally:
            os.close(devnull)

        exit_code = os.waitstatus_to_exitcode(status)
        if exit_code != 0:
            diagnostic = subprocess.run(
                [str(GNU_TIME), "-f", "%M", "--", str(binary), *arguments],
                capture_output=True,
                text=True,
                check=False,
            )
            raise RuntimeError(
                f"GNU time falhou ao medir {' '.join(arguments)} "
                f"(código {exit_code}): {diagnostic.stderr.strip()}"
            )
        text = report.read_text(encoding="utf-8").strip()
        try:
            return int(text.splitlines()[-1].strip())
        except (IndexError, ValueError) as error:
            raise RuntimeError(f"Saída inválida do GNU time: {text!r}") from error


def read_cpu():
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            key, separator, value = line.partition(":")
            if separator and key.strip() in ("model name", "Hardware"):
                model = value.strip()
                if model:
                    return model
    except OSError:
        pass
    return platform.processor() or "desconhecido"


def read_memory_total_mib():
    try:
        for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("MemTotal:"):
                kib = int(line.split()[1])
                return round(kib / 1024, 1)
    except (OSError, ValueError, IndexError):
        pass
    try:
        pages = os.sysconf("SC_PHYS_PAGES")
        page_size = os.sysconf("SC_PAGE_SIZE")
        return round(pages * page_size / (1024 * 1024), 1)
    except (ValueError, OSError):
        return None


def read_distro():
    try:
        for line in Path("/etc/os-release").read_text(encoding="utf-8").splitlines():
            if line.startswith("PRETTY_NAME="):
                value = line.split("=", 1)[1].strip()
                return value.strip('"')
    except OSError:
        pass
    return f"{platform.system()} {platform.release()}".strip()


def command_version(binary, arguments):
    try:
        result = subprocess.run(
            [str(binary), *arguments],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
    except OSError:
        return None
    if result.returncode != 0:
        return None
    return result.stdout.strip() or result.stderr.strip() or None


def collect_environment(binary):
    rustc = shutil.which("rustc")
    return {
        "cpu": read_cpu(),
        "cpu_cores": os.cpu_count(),
        "memory_total_mib": read_memory_total_mib(),
        "distro": read_distro(),
        "kernel": platform.release(),
        "package": command_version(binary, ["--version"]),
        "rustc": command_version(rustc, ["--version"]) if rustc else None,
    }


def benchmark(binary, sizes, runs):
    environment = collect_environment(binary)
    results = []
    with tempfile.TemporaryDirectory(prefix="myhttp-bench-") as directory:
        for size in sizes:
            workspace = Path(directory) / f"workspace-{size}.json"
            document = make_workspace(size)
            workspace.write_text(
                json.dumps(document, ensure_ascii=False, indent=2) + "\n",
                encoding="utf-8",
            )
            request_id = document["collections"][0]["requests"][-1]["id"]
            commands = {
                "inspect": ["--workspace", str(workspace), "inspect"],
                "check": [
                    "--workspace",
                    str(workspace),
                    "check",
                    request_id,
                ],
            }
            measured = {}
            for name, arguments in commands.items():
                times_ms = []
                for _ in range(runs):
                    times_ms.append(run_timed(binary, arguments))
                rss_kib = [
                    measure_peak_rss_kib(binary, arguments) for _ in range(runs)
                ]
                measured[name] = {
                    "runs": runs,
                    "time_ms": {
                        "samples": [round(value, 3) for value in times_ms],
                        **{
                            key: round(value, 3)
                            for key, value in summarize_times(times_ms).items()
                        },
                    },
                    "rss_kib": {
                        "samples": rss_kib,
                        "peak": max(rss_kib),
                    },
                }
            results.append(
                {
                    "requests": size,
                    "workspace_bytes": workspace.stat().st_size,
                    "commands": measured,
                }
            )
    return {
        "environment": environment,
        "parameters": {
            "sizes_requests": list(sizes),
            "runs": runs,
            "rss_method": "GNU time (-f %M) em execuções separadas",
            "rss_unit": "KiB (ru_maxrss do processo filho)",
        },
        "results": results,
    }


def format_markdown(report):
    env = report["environment"]
    runs = report["parameters"]["runs"]
    memory = env["memory_total_mib"]
    memory_text = f"{memory:g} MiB" if memory is not None else "desconhecida"
    lines = [
        "# Referência de desempenho do myhttp-engine",
        "",
        "## Ambiente",
        "",
        f"- CPU: {env['cpu']} ({env['cpu_cores']} núcleos lógicos)",
        f"- Memória total: {memory_text}",
        f"- Distro: {env['distro']}",
        f"- Kernel: {env['kernel']}",
        f"- Pacote: {env['package'] or 'desconhecido'}",
        f"- rustc: {env['rustc'] or 'indisponível'}",
        "",
        f"Repetições por comando e tamanho: {runs}.",
        "",
        "| Requisições | Comando | p50 (ms) | p95 (ms) | Pico RSS (MiB) |",
        "| ---: | --- | ---: | ---: | ---: |",
    ]
    for entry in report["results"]:
        for name, command in entry["commands"].items():
            timing = command["time_ms"]
            rss_mib = command["rss_kib"]["peak"] / 1024
            lines.append(
                f"| {entry['requests']} | {name} | "
                f"{timing['p50_ms']:.2f} | {timing['p95_ms']:.2f} | "
                f"{rss_mib:.2f} |"
            )
    return "\n".join(lines) + "\n"


def write_output(path, content):
    if str(path) == "-":
        sys.stdout.write(content)
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="Caminho do binário release myhttp-engine")
    parser.add_argument(
        "--sizes",
        type=int,
        nargs="+",
        default=list(DEFAULT_SIZES),
        help="Quantidades de requisições dos workspaces sintéticos",
    )
    parser.add_argument(
        "--runs",
        type=int,
        default=DEFAULT_RUNS,
        help="Repetições de cada comando por tamanho",
    )
    parser.add_argument("--json", dest="json_path", type=Path, help="Arquivo de saída JSON")
    parser.add_argument(
        "--markdown",
        dest="markdown_path",
        type=Path,
        default=Path("-"),
        help="Arquivo de saída Markdown (padrão: stdout)",
    )
    args = parser.parse_args(argv)

    binary = args.binary.resolve()
    if not binary.is_file():
        parser.error(f"binário não encontrado: {binary}")
    if args.runs < 1:
        parser.error("--runs deve ser pelo menos 1")
    if any(size < 1 for size in args.sizes):
        parser.error("--sizes deve conter apenas valores positivos")
    try:
        require_gnu_time()
    except RuntimeError as error:
        print(error, file=sys.stderr)
        return 1

    report = benchmark(binary, args.sizes, args.runs)
    if args.json_path is not None:
        write_output(
            args.json_path,
            json.dumps(report, ensure_ascii=False, indent=2) + "\n",
        )
    write_output(args.markdown_path, format_markdown(report))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
