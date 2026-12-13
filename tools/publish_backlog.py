#!/usr/bin/env python3
"""Publish the reviewed backlog to the project's GitHub repository."""
import argparse
import json
import re
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BACKLOG = ROOT / "docs/backlog.md"
ISSUE = re.compile(r"^### (P[0-3]-\d{2}) ([^\n]+)\n\n(.*?)(?=^### |\Z)", re.M | re.S)
DEPENDENCY = re.compile(r"^Depende de (.+)\.$", re.M)
CODE = re.compile(r"\bP[0-3]-\d{2}\b")
MARKER = re.compile(r"<!-- myhttp-backlog: (P[0-3]-\d{2}) -->")


def load_issues():
    issues = []
    seen = set()
    source = BACKLOG.read_text(encoding="utf-8")
    for code, title, body in ISSUE.findall(source):
        dependency = DEPENDENCY.search(body)
        needs = CODE.findall(dependency[1]) if dependency else []
        if code in seen or set(needs) - seen or "- [ ] " not in body:
            raise ValueError(f"Issue inválida ou dependência fora de ordem: {code}")
        seen.add(code)
        issues.append({"code": code, "title": title, "body": body.strip(), "needs": needs})
    if not issues or len(issues) != len(re.findall(r"^### ", source, re.M)):
        raise ValueError("O backlog contém cabeçalhos de issues inválidos.")
    return issues


def command(*args, checked=True):
    result = subprocess.run(args, cwd=ROOT, text=True, capture_output=True)
    if checked and result.returncode:
        raise RuntimeError(result.stderr.strip() or result.stdout.strip())
    return result


def open_repository(repository):
    metadata = command("gh", "api", f"repos/{repository}", checked=False)
    if metadata.returncode and "(HTTP 404)" in metadata.stderr:
        owner = command("gh", "api", "user", "--jq", ".login").stdout.strip()
        if repository.split("/")[0].casefold() != owner.casefold():
            raise RuntimeError("Crie o repositório na organização antes de publicar.")
        command("gh", "repo", "create", repository, "--private",
                "--description", "Cliente HTTP desktop local em Rust")
        metadata = command("gh", "api", f"repos/{repository}")
    elif metadata.returncode:
        raise RuntimeError(metadata.stderr.strip())
    repo = json.loads(metadata.stdout)
    if not repo["private"]:
        raise RuntimeError("A publicação requer um repositório privado.")
    if repo["size"] == 0:
        command("git", "-c", "credential.helper=", "-c", "credential.helper=!gh auth git-credential",
                "push", f"https://github.com/{repository}.git", "main:main")
    command("gh", "api", f"repos/{repository}/contents/docs/backlog.md?ref=main")


def publish(repository, backlog):
    open_repository(repository)
    response = command("gh", "api", "--paginate", "--slurp",
                       f"repos/{repository}/issues?state=all&per_page=100")
    existing = {}
    for page in json.loads(response.stdout):
        for issue in page:
            if "pull_request" in issue:
                continue
            marker = MARKER.search(issue["body"] or "")
            if marker:
                code = marker[1]
                if code in existing:
                    raise RuntimeError(f"Há mais de uma issue para {code}.")
                existing[code] = issue["number"]

    for issue in backlog:
        code = issue["code"]
        if code in existing:
            print(f"{code} https://github.com/{repository}/issues/{existing[code]}", flush=True)
            continue
        body = issue["body"]
        if issue["needs"]:
            body = DEPENDENCY.sub(
                "Depende de " + ", ".join(f"#{existing[needed]}" for needed in issue["needs"]) + ".",
                body,
            )
        body += (f"\n\n[Pesquisa de mercado](https://github.com/{repository}/blob/main/docs/pesquisa-de-mercado.md)"
                 f"\n\n<!-- myhttp-backlog: {code} -->\n")
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8") as draft:
            draft.write(body)
            draft.flush()
            url = command("gh", "issue", "create", "--repo", repository,
                          "--title", f"[{code}] {issue['title']}", "--body-file", draft.name).stdout.strip()
        existing[code] = int(url.rsplit("/", 1)[1])
        print(f"{code} {url}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", help="Repositório GitHub privado, no formato dono/nome")
    parser.add_argument("--dry-run", action="store_true", help="Valida e exibe as issues em JSON")
    args = parser.parse_args()
    if not args.dry_run and not re.fullmatch(r"[A-Za-z0-9-]+/[A-Za-z0-9_.-]+", args.repo or ""):
        parser.error("use --repo dono/nome ou --dry-run")
    try:
        backlog = load_issues()
        if args.dry_run:
            print(json.dumps(backlog, ensure_ascii=False, indent=2))
        else:
            publish(args.repo, backlog)
    except (OSError, RuntimeError, ValueError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
