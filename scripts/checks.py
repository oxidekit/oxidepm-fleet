#!/usr/bin/env python3
"""Check Git history and compare the pinned View API schemas."""

import argparse
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
SCHEMAS = ROOT / "contract/schemas"
RULE_NAME = re.compile(r"[a-z0-9-]+")


def git(repo, *args, check=True):
    return subprocess.run(
        ("git", "-C", repo, *args), capture_output=True, check=check
    )


def load_pin():
    commit, *paths = (ROOT / "contract/PINNED").read_text().splitlines()
    if not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise ValueError("invalid contract source revision")
    if (
        not paths
        or len(paths) != len(set(paths))
        or any(
            PurePosixPath(path).parent.as_posix() != "ui-web/schemas"
            or not re.fullmatch(r"[a-z-]+\.schema\.json", PurePosixPath(path).name)
            for path in paths
        )
        or {PurePosixPath(path).name for path in paths}
        != {path.name for path in SCHEMAS.glob("*.schema.json")}
    ):
        raise ValueError("invalid contract paths")
    return commit, paths


def resolve_commit(repo, ref):
    return git(
        repo, "rev-parse", "--verify", "--end-of-options", ref + "^{commit}"
    ).stdout.decode().strip()


def drift(args):
    commit = resolve_commit(args.repo, args.ref)
    _, paths = load_pin()
    upstream_paths = git(
        args.repo, "ls-tree", "-rz", "--name-only", commit, "--", "ui-web/schemas/"
    ).stdout.decode().split("\0")
    extra = {
        path for path in upstream_paths
        if PurePosixPath(path).parent.as_posix() == "ui-web/schemas"
        and path.endswith(".schema.json")
    }.difference(paths)
    for path in sorted(extra):
        print(f"added {path}")
    failed = bool(extra)
    for path in paths:
        upstream = git(args.repo, "show", f"{commit}:{path}", check=False)
        if upstream.returncode:
            print(f"missing {path}")
        elif upstream.stdout != (SCHEMAS / PurePosixPath(path).name).read_bytes():
            print(f"changed {path}")
        else:
            continue
        failed = True
    return failed


def marker_rules(path):
    yield "merge-conflict", re.compile(r"^(?:<{7}|>{7})(?: |$)")
    if path is None:
        return
    for line in path.read_text().splitlines():
        if line and not line.startswith("#"):
            name, expression = line.split("\t", 1)
            if not RULE_NAME.fullmatch(name) or not expression:
                raise ValueError("invalid marker rule")
            yield name, re.compile(expression, re.IGNORECASE)


def secret_rules():
    patterns = {
        "private-key": r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----",
        "github-token": r"\b(?:gh[pousr]_|github_pat_)[a-z0-9_]{20,}\b",
        "service-token": r"\b(?:sk-|xox[abprs]-)[a-z0-9_-]{20,}\b",
        "access-key": r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
        "secret-assignment": r"""\b(?:api[_-]?key|password|secret|token)\s*[:=]\s*["']?[a-f0-9]{40,}\b""",
        "bearer-header": r"\bauthorization\s*:\s*bearer\s+\S+",
        "signed-token": r"\beyJ[a-z0-9_-]+\.eyJ[a-z0-9_-]+\.[a-z0-9_-]+\b",
    }
    return [(name, re.compile(pattern, re.IGNORECASE)) for name, pattern in patterns.items()]


def additions(repo, commit):
    patch = git(
        repo, "show", "--format=", "--first-parent", "--diff-merges=first-parent",
        "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames", "--text",
        "--unified=0", "--src-prefix=a/", "--dst-prefix=b/", commit, "--",
    ).stdout.decode(errors="replace")
    path, number, in_hunk = None, 0, False
    for line in patch.split("\n"):
        if line.startswith("diff --git "):
            in_hunk = False
        elif not in_hunk and line.startswith("+++ "):
            path = line[4:].removeprefix("b/")
        elif match := re.match(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@", line):
            number = int(match[1])
            in_hunk = True
        elif in_hunk and line.startswith("+"):
            yield f"{path}:{number}", line[1:]
            number += 1
        elif in_hunk and line.startswith(" "):
            number += 1


def scan(args):
    if not re.fullmatch(r"[^.\s][^\s]*?\.\.[^.\s][^\s]*", args.range):
        raise ValueError("expected a base..head range")
    markers = args.command == "markers"
    rules = list(marker_rules(args.rules)) if markers else secret_rules()
    base, head = (resolve_commit(args.repo, ref) for ref in args.range.split(".."))
    commits = git(
        args.repo, "rev-list", "--reverse", f"{base}..{head}", "--"
    ).stdout.decode().split()
    failed = False
    for commit in commits:
        author, message = git(
            args.repo, "show", "-s", "--format=%an <%ae>%x00%B", commit, "--"
        ).stdout.decode(errors="replace").split("\0", 1)
        if markers and args.author is not None and args.author != author:
            print(f"{commit}:author unexpected-author")
            failed = True
        message_lines = (
            (f"message:{i}", line) for i, line in enumerate(message.splitlines(), 1)
        )
        for lines in (message_lines, additions(args.repo, commit)):
            for location, line in lines:
                for name, pattern in rules:
                    if pattern.search(line):
                        print(f"{commit}:{location} {name}")
                        failed = True
    return failed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("markers", "secrets", "drift"):
        command = commands.add_parser(name)
        command.add_argument("repo", type=Path)
        if name == "drift":
            command.add_argument("ref")
            command.set_defaults(run=drift)
        else:
            command.add_argument("range")
            command.set_defaults(run=scan)
        if name == "markers":
            command.add_argument("--rules", type=Path)
            command.add_argument("--author")
    args = parser.parse_args()
    try:
        return int(args.run(args))
    except (OSError, ValueError, re.error, subprocess.CalledProcessError):
        print(f"{args.command}: invalid input or Git command failed", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
