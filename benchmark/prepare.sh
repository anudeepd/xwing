#!/usr/bin/env bash
# Create the read-only benchmark corpus. Safe to rerun.
set -euo pipefail
DEST="${1:-/tmp/xwing-bench-data}"
mkdir -p "$DEST/10k"
printf 'hello from the benchmark corpus\n' > "$DEST/hello.txt"
if [ ! -f "$DEST/big.bin" ] || [ "$(stat -f%z "$DEST/big.bin" 2>/dev/null || stat -c%s "$DEST/big.bin")" -lt 536870912 ]; then
  echo "writing 512 MiB big.bin"
  dd if=/dev/zero of="$DEST/big.bin" bs=1m count=512 status=none
fi
if [ ! -f "$DEST/upload.bin" ] || [ "$(stat -f%z "$DEST/upload.bin" 2>/dev/null || stat -c%s "$DEST/upload.bin")" -lt 268435456 ]; then
  echo "writing 256 MiB upload.bin"
  dd if=/dev/zero of="$DEST/upload.bin" bs=1m count=256 status=none
fi
for i in $(seq 0 9999); do
  path="$DEST/10k/$(printf 'f%05d.txt' "$i")"
  [ -f "$path" ] || printf x > "$path"
done
echo "corpus: $DEST"
du -sh "$DEST"
