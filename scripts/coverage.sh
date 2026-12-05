#!/usr/bin/env bash
# Run the test suite under line and branch coverage and enforce the floor.
# The behavior matrix is tracked separately in docs/testing.md; coverage is
# not a substitute for it.
#
# The pass/fail number comes from scripts/coverage-union.py, which unions
# counters by source location. cargo-llvm-cov's own totals count the same
# source region once per test binary that links it, so a branch exercised by
# one binary can still be reported as missing by another binary's copy. The
# llvm totals are printed for reference; the union is the gate.
set -euo pipefail
cd "$(dirname "$0")/.."
MIN_LINES="${MIN_LINES:-100}"
MIN_BRANCHES="${MIN_BRANCHES:-100}"
export RUSTC_BOOTSTRAP=1

cargo llvm-cov clean --workspace >/dev/null
cargo llvm-cov --workspace --all-targets --branch --json \
  --output-path target/coverage.json "$@" >/dev/null

python3 - target/coverage.json <<'PY'
import json
import sys

totals = json.load(open(sys.argv[1]))["data"][0]["totals"]
print(
    "llvm totals: "
    f"lines {totals['lines']['percent']:.2f}% "
    f"branches {totals['branches']['percent']:.2f}% "
    f"regions {totals['regions']['percent']:.2f}%"
)
PY

python3 scripts/coverage-union.py target/coverage.json \
  --min-lines "$MIN_LINES" --min-branches "$MIN_BRANCHES"

cargo llvm-cov report --workspace --branch
