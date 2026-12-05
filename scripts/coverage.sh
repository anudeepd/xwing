#!/usr/bin/env bash
# Run the test suite under line and branch coverage and enforce the floor.
# The behavior matrix is tracked separately in docs/testing.md; coverage is
# not a substitute for it.
set -euo pipefail
cd "$(dirname "$0")/.."
MIN_LINES="${MIN_LINES:-90}"
MIN_BRANCHES="${MIN_BRANCHES:-70}"
export RUSTC_BOOTSTRAP=1

cargo llvm-cov clean --workspace >/dev/null
cargo llvm-cov --workspace --all-targets --branch --json \
  --output-path target/coverage.json "$@" >/dev/null

python3 - target/coverage.json "$MIN_LINES" "$MIN_BRANCHES" <<'PY'
import json
import sys

path, min_lines, min_branches = sys.argv[1], float(sys.argv[2]), float(sys.argv[3])
totals = json.load(open(path))["data"][0]["totals"]
lines = totals["lines"]["percent"]
branches = totals["branches"]["percent"]
print(f"lines {lines:.2f}% (floor {min_lines:.2f}%), branches {branches:.2f}% (floor {min_branches:.2f}%)")
if lines < min_lines or branches < min_branches:
    raise SystemExit(1)
PY

cargo llvm-cov report --workspace --branch
