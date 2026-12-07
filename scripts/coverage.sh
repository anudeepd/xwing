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
# The pass/fail number comes from scripts/coverage-union.mjs, which unions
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
  local log="${output%.json}.log"
  shift
  cargo llvm-cov clean --workspace >/dev/null
  # Keep successful runs quiet, but print the test output when a build or a
  # test fails. Redirecting everything to /dev/null hid the failing test name
  # from CI.
  if ! cargo llvm-cov --workspace --all-targets --branch --json \
    --output-path "$output" "$@" >"$log" 2>&1; then
    cat "$log"
    return 1
  fi
}

run_coverage target/coverage-default.json
run_coverage target/coverage-ldap.json --features ldap

node scripts/coverage-union.mjs \
  target/coverage-default.json target/coverage-ldap.json \
  --root "$ROOT" \
  --min-lines "$MIN_LINES" --min-branches "$MIN_BRANCHES" \
  --merged target/coverage.json \
  --lcov coverage/rust-lcov.info
