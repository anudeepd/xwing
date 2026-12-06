#!/usr/bin/env bash
# Run the test suite under line and branch coverage and enforce the floor.
# The behavior matrix is tracked separately in docs/testing.md; coverage is
# not a substitute for it.
#
# The `ldap` feature is optional, so the gate measures both builds:
#   - default: the no-LDAP fallback paths
#   - --features ldap: the embedded LDAP paths
# A source file can only exist in one of the two, so both are required.
#
# The pass/fail number comes from scripts/coverage-union.py, which unions
# counters by source location. cargo-llvm-cov's own totals count the same
# source region once per test binary that links it, so a branch exercised by
# one binary can still be reported as missing by another binary's copy.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$(pwd)"
MIN_LINES="${MIN_LINES:-100}"
MIN_BRANCHES="${MIN_BRANCHES:-100}"
export RUSTC_BOOTSTRAP=1

run_coverage() {
  local output=$1
  shift
  cargo llvm-cov clean --workspace >/dev/null
  cargo llvm-cov --workspace --all-targets --branch --json \
    --output-path "$output" "$@" >/dev/null
}

run_coverage target/coverage-default.json
run_coverage target/coverage-ldap.json --features ldap

python3 - target/coverage-default.json target/coverage-ldap.json "$ROOT" <<'PY'
import json
import sys

default_path, ldap_path, root = sys.argv[1:4]
root = root.rstrip("/") + "/"
files = []
for path in (default_path, ldap_path):
    data = json.load(open(path))["data"][0]
    totals = data["totals"]
    print(
        f"{path.split('/')[-1]}: "
        f"lines {totals['lines']['percent']:.2f}% "
        f"branches {totals['branches']['percent']:.2f}% "
        f"regions {totals['regions']['percent']:.2f}%"
    )
    files.extend(
        file for file in data["files"] if file["filename"].startswith(root)
    )
json.dump({"data": [{"files": files}]}, open("target/coverage.json", "w"))
PY

if ! python3 scripts/coverage-union.py target/coverage.json "$ROOT/" \
  --min-lines "$MIN_LINES" --min-branches "$MIN_BRANCHES"; then
  echo "uncovered source:"
  python3 scripts/coverage-union.py target/coverage.json "$ROOT/" --missing
  exit 1
fi
