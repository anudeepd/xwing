#!/usr/bin/env bash
# Repeatable byte-level checks against the release binary.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DATA="${1:-/tmp/xwing-bench-data}"
PORT="${PORT:-9491}"
BIN="$ROOT/target/release/xwing"
WORK="$(mktemp -d)"
trap 'kill "$PID" 2>/dev/null || true; rm -rf "$WORK"' EXIT

[ -x "$BIN" ] || { echo "build target/release/xwing first"; exit 1; }
[ -f "$DATA/big.bin" ] || { echo "run benchmark/prepare.sh first"; exit 1; }

"$BIN" serve --root "$DATA" --port "$PORT" --no-open >"$WORK/server.log" 2>&1 &
PID=$!
for _ in $(seq 1 100); do
  if curl -fsS "http://127.0.0.1:$PORT/_xwing/readyz" >/dev/null 2>&1; then break; fi
  sleep 0.05
done
curl -fsS "http://127.0.0.1:$PORT/_xwing/readyz" >/dev/null

curl -fsS "http://127.0.0.1:$PORT/big.bin" -o "$WORK/full.bin"
cmp "$DATA/big.bin" "$WORK/full.bin"
echo "full download: byte match"

curl -fsS -H 'Range: bytes=100000000-100000099' "http://127.0.0.1:$PORT/big.bin" -o "$WORK/range.bin"
dd if="$DATA/big.bin" bs=1 skip=100000000 count=100 2>/dev/null >"$WORK/range.expected"
cmp "$WORK/range.bin" "$WORK/range.expected"
echo "range download: byte match"

curl -fsS -H 'Accept-Encoding: gzip' -H 'Accept: application/vnd.xwing.directory+json' \
  "http://127.0.0.1:$PORT/10k/" -o "$WORK/list.gz"
gunzip -c "$WORK/list.gz" >"$WORK/list.json"
node - "$WORK/list.json" <<'JS'
const fs = require("node:fs");
const data = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
if (data.version !== 1) throw new Error("unexpected listing version");
if (data.files.length !== 10_000) throw new Error("unexpected listing length");
console.log("gzip listing: 10000 entries");
JS

curl -fsS "http://127.0.0.1:$PORT/hello.txt" -o "$WORK/hello.txt"
cmp "$DATA/hello.txt" "$WORK/hello.txt"
echo "small download: byte match"
