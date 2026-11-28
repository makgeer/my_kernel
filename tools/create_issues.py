#!/usr/bin/env python3
"""create_issues.py — создаёт issues на GitHub из tools/issues/*.md.

Зачем: тексты issues хранятся в репозитории (версионируются, ревьюятся),
а скрипт переносит их на GitHub. Идемпотентен: повторный запуск не
создаёт дубликаты (сверка по заголовку).

Требуется токен с правом Issues: write:
  - fine-grained PAT: Repository permissions -> Issues: Read and write;
  - classic PAT: scope `public_repo` (для публичного репозитория).

Запуск:
  GH_TOKEN=ghp_... python3 tools/create_issues.py
  GH_TOKEN=... python3 tools/create_issues.py --dry-run
  GH_TOKEN=... python3 tools/create_issues.py --repo owner/name

Токен НЕ печатается и не сохраняется на диск.
"""

import argparse
import json
import os
import pathlib
import re
import subprocess
import sys
import urllib.error
import urllib.request

# Заголовки issues — на русском. Если stdout терминала в latin-1/ascii
# (LC_ALL=C, pipe, чужой PYTHONIOENCODING), print() падает с
# UnicodeEncodeError. Переводим оба потока в UTF-8 до первого вывода.
for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(encoding="utf-8", errors="replace")
    except (AttributeError, ValueError):
        pass

ROOT = pathlib.Path(__file__).resolve().parent.parent
ISSUES_DIR = ROOT / "tools" / "issues"

LABELS = {
    "bug": "d73a4a",
    "security": "b60205",
    "memory": "5319e7",
    "scheduler": "1d76db",
    "tech-debt": "fbca04",
    "uefi": "0e8a16",
    "docs": "0075ca",
}


def repo_from_git() -> str | None:
    try:
        out = subprocess.run(
            ["git", "remote", "get-url", "origin"],
            cwd=ROOT, capture_output=True, text=True, check=True,
        ).stdout.strip()
    except (subprocess.CalledProcessError, FileNotFoundError):
        return None
    m = re.search(r"github\.com[:/](?P<owner>[^/]+)/(?P<repo>[^/.]+)", out)
    return f"{m.group('owner')}/{m.group('repo')}" if m else None


def parse_issue(path: pathlib.Path) -> tuple[str, list[str], str] | None:
    text = path.read_text(encoding="utf-8")
    m = re.match(r"^---\n(.*?)\n---\n(.*)$", text, re.S)
    if not m:
        print(f"SKIP {path.name}: нет frontmatter")
        return None
    meta, body = m.group(1), m.group(2).strip()
    title = None
    labels: list[str] = []
    for line in meta.splitlines():
        key, _, value = line.partition(":")
        key, value = key.strip(), value.strip()
        if key == "title":
            title = value.strip('"')
        elif key == "labels":
            labels = [v.strip() for v in value.split(",") if v.strip()]
    if not title:
        print(f"SKIP {path.name}: нет title")
        return None
    return title, labels, body


def api(method: str, url: str, token: str, payload: dict | None = None):
    # ensure_ascii=True: тело остаётся ASCII (\uXXXX), поэтому ни один
    # слой (HTTP-заголовки, http.client) не сможет упасть на latin-1.
    data = (
        json.dumps(payload, ensure_ascii=True).encode("utf-8")
        if payload is not None
        else None
    )
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Authorization", f"Bearer {token}")
    req.add_header("Accept", "application/vnd.github+json")
    req.add_header("X-GitHub-Api-Version", "2022-11-28")
    if data:
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            raw = resp.read()
            return resp.status, json.loads(raw) if raw else None
    except urllib.error.HTTPError as e:
        body = e.read().decode(errors="replace")
        return e.code, body


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", default=None, help="owner/name (по умолчанию из git)")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args()

    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if not token:
        print("ERROR: задайте GH_TOKEN или GITHUB_TOKEN", file=sys.stderr)
        return 2

    repo = args.repo or repo_from_git()
    if not repo:
        print("ERROR: не удалось определить репозиторий (--repo owner/name)",
              file=sys.stderr)
        return 2

    files = sorted(ISSUES_DIR.glob("*.md"))
    if not files:
        print(f"ERROR: нет файлов в {ISSUES_DIR}", file=sys.stderr)
        return 2

    issues = [x for x in (parse_issue(f) for f in files) if x]
    print(f"repo={repo}, issues в каталоге: {len(issues)}")

    if args.dry_run:
        for title, labels, _ in issues:
            print(f"  [dry-run] {title}  [{', '.join(labels)}]")
        return 0

    # Метки (422 = уже существует — не ошибка).
    for name, color in LABELS.items():
        status, _ = api("POST", f"https://api.github.com/repos/{repo}/labels",
                        token, {"name": name, "color": color})
        if status not in (201, 422):
            print(f"WARN: label {name}: HTTP {status}")

    # Существующие issues (включая закрытые), кроме PR.
    status, data = api(
        "GET",
        f"https://api.github.com/repos/{repo}/issues?state=all&per_page=100",
        token,
    )
    if status != 200:
        print(f"ERROR: не удалось получить список issues: HTTP {status}: {data}",
              file=sys.stderr)
        return 1
    existing = {
        item["title"]
        for item in data
        if isinstance(item, dict) and "pull_request" not in item
    }
    print(f"существующих issues: {len(existing)}")

    created = skipped = failed = 0
    for title, labels, body in issues:
        if title in existing:
            print(f"  SKIP (уже есть): {title}")
            skipped += 1
            continue
        status, data = api(
            "POST", f"https://api.github.com/repos/{repo}/issues", token,
            {"title": title, "body": body, "labels": labels},
        )
        if status == 201 and isinstance(data, dict):
            print(f"  OK  #{data.get('number')}: {title}")
            created += 1
        else:
            print(f"  FAIL: {title}: HTTP {status}: {data}")
            failed += 1

    print(f"итог: создано={created}, пропущено={skipped}, ошибок={failed}")
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
