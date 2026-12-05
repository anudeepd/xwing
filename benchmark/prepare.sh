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
python3 - "$DEST/10k" <<'PY'
import os, sys
root = sys.argv[1]
for i in range(10_000):
    path = os.path.join(root, f"f{i:05d}.txt")
    if not os.path.exists(path):
        with open(path, "w") as handle:
            handle.write("x")
PY
echo "corpus: $DEST"
du -sh "$DEST"
