#!/usr/bin/env python3
"""Single-stream PUT benchmark for xwing-rs and Python xwing.

Copyparty uses a different upload protocol, so it is not included here.
"""

from __future__ import annotations

import json
import os
import signal
import statistics
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DATA = Path("/tmp/xwing-bench-data")
WORK = Path("/tmp/xwing-upload-bench")
RUST = ROOT / "target/release/xwing"
PORTS = {"rust": 9301, "python": 9302}


def wait(port: int, path: str) -> None:
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}{path}", timeout=1):
                return
        except (urllib.error.URLError, TimeoutError, ConnectionError):
            time.sleep(0.05)
    raise SystemExit(f"server on {port} did not start")


def start(name: str) -> subprocess.Popen:
    users = WORK / "users.yaml"
    if name == "rust":
        command = [
            str(RUST),
            "serve",
            "--root",
            str(WORK / "root-rust"),
            "--users-config",
            str(users),
            "--port",
            str(PORTS["rust"]),
            "--no-open",
            "--trusted-auth-proxy",
            "127.0.0.1/32",
        ]
        health = "/_xwing/healthz"
    else:
        command = [
            "uv",
            "run",
            "--project",
            str(ROOT),
            "--python",
            "3.12",
            "xwing",
            "serve",
            "--root",
            str(WORK / "root-python"),
            "--users-config",
            str(users),
            "--host",
            "127.0.0.1",
            "--port",
            str(PORTS["python"]),
            "--no-open",
            "--trusted-auth-proxy",
            "127.0.0.1/32",
        ]
        health = "/"
    log = open(ROOT / "benchmark" / f"upload-{name}.log", "wb")
    proc = subprocess.Popen(
        command,
        cwd=str(ROOT),
        stdout=log,
        stderr=subprocess.STDOUT,
        start_new_session=True,
    )
    wait(PORTS[name], health)
    return proc


def stop(proc: subprocess.Popen) -> None:
    try:
        os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
    except ProcessLookupError:
        return
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        os.killpg(os.getpgid(proc.pid), signal.SIGKILL)


def upload(port: int) -> tuple[float, int]:
    source = DATA / "upload.bin"
    target = WORK / "root" / "upload.bin"
    target.unlink(missing_ok=True)
    started = time.monotonic()
    result = subprocess.run(
        [
            "curl",
            "-sS",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code}",
            "-X",
            "PUT",
            "-H",
            "X-Forwarded-User: alice",
            "--data-binary",
            f"@{source}",
            f"http://127.0.0.1:{port}/upload.bin",
        ],
        text=True,
        capture_output=True,
        timeout=300,
    )
    elapsed = time.monotonic() - started
    code = int(result.stdout.strip() or 0)
    return elapsed, code


def main() -> int:
    WORK.mkdir(parents=True, exist_ok=True)
    for name in ("root-rust", "root-python"):
        (WORK / name).mkdir(exist_ok=True)
    (WORK / "users.yaml").write_text('users:\n  "*": rwd\n')
    source = DATA / "upload.bin"
    if not source.exists() or source.stat().st_size != 256 * 1024 * 1024:
        with open(source, "wb") as handle:
            handle.truncate(256 * 1024 * 1024)
    # The curl target differs per server root; both mount their own root.
    results = {}
    for name in ("rust", "python"):
        proc = start(name)
        try:
            # warmup
            subprocess.run(
                [
                    "curl", "-sS", "-o", "/dev/null", "-X", "PUT",
                    "-H", "X-Forwarded-User: alice",
                    "--data-binary", f"@{source}",
                    f"http://127.0.0.1:{PORTS[name]}/upload.bin",
                ],
                timeout=300,
            )
            samples = []
            for _ in range(5):
                elapsed, code = upload(PORTS[name])
                if code != 204:
                    raise SystemExit(f"{name} PUT returned {code}")
                samples.append(256 / elapsed)
            results[name] = {
                "median_mib_s": round(statistics.median(samples), 1),
                "min_mib_s": round(min(samples), 1),
                "max_mib_s": round(max(samples), 1),
            }
        finally:
            stop(proc)
    print(json.dumps(results, indent=2))
    (ROOT / "benchmark" / "upload-results.json").write_text(
        json.dumps(results, indent=2) + "\n"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
