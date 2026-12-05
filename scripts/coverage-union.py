#!/usr/bin/env python3
"""Union line and branch coverage by source location.

cargo-llvm-cov's JSON summary counts the same source region separately in
every test binary that links it. That double-counts branches when, for
example, the library test binary and an integration test binary compile the
same function. This gate unions the counters by source location instead:
a line is covered when any segment on it ran, and a branch outcome is
covered when any instantiation took it. The result is the coverage of the
source, not of the build artifacts.

Usage:
    ./scripts/coverage-union.py [coverage.json] [--min-lines N] [--min-branches N]
    ./scripts/coverage-union.py --missing [filename-filter]
"""

from __future__ import annotations

import json
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def load(path: Path) -> list[dict]:
    return json.loads(path.read_text())["data"][0]["files"]


def merged(files: list[dict]) -> dict[str, dict]:
    by_name: dict[str, dict] = {}
    for file in files:
        target = by_name.setdefault(
            file["filename"], {"segments": {}, "branches": {}}
        )
        for segment in file["segments"]:
            line, _column, count, has_count = segment[:4]
            if has_count:
                target["segments"][line] = max(target["segments"].get(line, 0), count)
        for branch in file.get("branches", []):
            if len(branch) < 6:
                continue
            key = (branch[0], branch[1], branch[2], branch[3])
            counts = target["branches"].setdefault(key, [0, 0])
            counts[0] = max(counts[0], branch[4])
            counts[1] = max(counts[1], branch[5])
    return by_name


def line_coverage(files: list[dict]) -> tuple[int, int, list[tuple[str, int]]]:
    covered = 0
    total = 0
    missing: list[tuple[str, int]] = []
    for name, file in merged(files).items():
        for line, count in file["segments"].items():
            total += 1
            if count > 0:
                covered += 1
            else:
                missing.append((name, line))
    return covered, total, sorted(missing)


def branch_coverage(files: list[dict]) -> tuple[int, int, list[tuple[str, int, str]]]:
    covered = 0
    total = 0
    missing: list[tuple[str, int, str]] = []
    for name, file in merged(files).items():
        for (line, _column, _end_line, _end_column), counts in file["branches"].items():
            for outcome, count in (("true", counts[0]), ("false", counts[1])):
                total += 1
                if count > 0:
                    covered += 1
                else:
                    missing.append((name, line, outcome))
    return covered, total, sorted(missing)


def main() -> int:
    args = sys.argv[1:]
    path = ROOT / "target" / "coverage.json"
    min_lines = 100.0
    min_branches = 100.0
    missing = False
    needle = None
    index = 0
    while index < len(args):
        arg = args[index]
        if arg == "--missing":
            missing = True
        elif arg == "--min-lines":
            index += 1
            min_lines = float(args[index])
        elif arg == "--min-branches":
            index += 1
            min_branches = float(args[index])
        elif arg.startswith("-"):
            print(f"unknown option {arg}", file=sys.stderr)
            return 2
        elif arg.endswith(".json"):
            path = Path(arg)
        else:
            needle = arg
        index += 1

    files = load(path)
    if needle:
        files = [file for file in files if needle in file["filename"]]

    lines_covered, lines_total, missing_lines = line_coverage(files)
    branches_covered, branches_total, missing_branches = branch_coverage(files)
    line_percent = 100.0 * lines_covered / lines_total if lines_total else 100.0
    branch_percent = 100.0 * branches_covered / branches_total if branches_total else 100.0

    if missing:
        sources = {
            file["filename"]: Path(file["filename"]).read_text().splitlines()
            for file in files
        }
        for name, line in missing_lines:
            text = sources[name][line - 1].strip() if line <= len(sources[name]) else ""
            print(f"LINE {name}:{line}: {text[:120]}")
        for name, line, outcome in missing_branches:
            text = sources[name][line - 1].strip() if line <= len(sources[name]) else ""
            print(f"BRANCH {outcome} {name}:{line}: {text[:120]}")
        return 0

    print(
        f"lines {lines_covered}/{lines_total} ({line_percent:.2f}%) "
        f"branches {branches_covered}/{branches_total} ({branch_percent:.2f}%)"
    )
    if line_percent < min_lines or branch_percent < min_branches:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
