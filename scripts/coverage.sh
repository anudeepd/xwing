#!/usr/bin/env bash
# Run the test suite under coverage and enforce the project gate.
# MIN_LINES defaults to 80. The behavior matrix is tracked separately in
# docs/testing.md; line coverage is not a substitute for it.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo llvm-cov clean --workspace >/dev/null
cargo llvm-cov --workspace --all-targets --fail-under-lines "${MIN_LINES:-80}" "$@"
