#!/usr/bin/env python3
"""Interleaved local benchmarks for xwing-rs, Python xwing, and copyparty.

This is a loopback benchmark, not a production capacity test. It reports error
counts, run-to-run spread, RSS, and startup time so the number has a limiter.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import signal
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PY_XWING = ROOT
COPYPARTY = Path("/Users/puppyseal/Documents/code_repos/experiments/copyparty-ref")
DATA = Path("/tmp/xwing-bench-data")
RUST_BIN = ROOT / "target/release/xwing"
RESULTS_JSON = ROOT / "benchmark/results.json"
RESULTS_MD = ROOT / "benchmark/RESULTS.md"

PORTS = {"rust": 9201, "python": 9202, "copyparty": 9203}
DIR_JSON = "application/vnd.xwing.directory+json"


class Side:
    def __init__(self, name: str, port: int, command: list[str], health: str):
        self.name = name
        self.port = port
        self.command = command
        self.health = health
        self.process: subprocess.Popen | None = None
        self.pid: int | None = None
        self.startup_ms: float | None = None
        self.log = ROOT / "benchmark" / f"{name}.log"

    @property
    def base(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def start(self) -> None:
        self.log.parent.mkdir(parents=True, exist_ok=True)
        log = open(self.log, "wb")
        started = time.monotonic()
        self.process = subprocess.Popen(
            self.command,
            cwd=str(ROOT),
            stdout=log,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        deadline = started + 45
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise SystemExit(f"{self.name} exited early; see {self.log}")
            try:
                request = urllib.request.Request(self.base + self.health)
                request.add_header("Accept", "text/html")
                with urllib.request.urlopen(request, timeout=1) as response:
                    if 200 <= response.status < 500:
                        self.startup_ms = (time.monotonic() - started) * 1000
                        break
            except (urllib.error.URLError, TimeoutError, ConnectionError):
                pass
            time.sleep(0.05)
        else:
            raise SystemExit(f"{self.name} did not become ready; see {self.log}")
        self.pid = listening_pid(self.port) or self.process.pid

    def stop(self) -> None:
        if self.process is None:
            return
        try:
            os.killpg(os.getpgid(self.process.pid), signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(os.getpgid(self.process.pid), signal.SIGKILL)
            except ProcessLookupError:
                pass
        self.process = None
        self.pid = None


def listening_pid(port: int) -> int | None:
    try:
        out = subprocess.check_output(
            ["lsof", "-nP", f"-iTCP:{port}", "-sTCP:LISTEN", "-t"], text=True
        )
    except (subprocess.CalledProcessError, FileNotFoundError):
        return None
    for line in out.splitlines():
        line = line.strip()
        if line.isdigit():
            return int(line)
    return None


def rss_mb(pid: int) -> float | None:
    try:
        out = subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)], text=True)
        return int(out.strip()) / 1024.0
    except (subprocess.CalledProcessError, ValueError):
        return None


def build_sides() -> dict[str, Side]:
    rust = [
        str(RUST_BIN),
        "serve",
        "--root",
        str(DATA),
        "--port",
        str(PORTS["rust"]),
        "--no-open",
    ]
    python = [
        "uv",
        "run",
        "--project",
        str(PY_XWING),
        "--python",
        "3.12",
        "xwing",
        "serve",
        "--root",
        str(DATA),
        "--host",
        "127.0.0.1",
        "--port",
        str(PORTS["python"]),
        "--no-open",
    ]
    copyparty = [
        "uv",
        "run",
        "--project",
        str(COPYPARTY),
        "--python",
        "3.12",
        "--with",
        "jinja2",
        "python",
        "-m",
        "copyparty",
        "-p",
        str(PORTS["copyparty"]),
        "-i",
        "127.0.0.1",
        "-v",
        f"{DATA}::r",
        "-q",
        "--no-crt",
        "--http-only",
        "--no-thumb",
        "-nw",
    ]
    return {
        "rust": Side("rust", PORTS["rust"], rust, "/_xwing/healthz"),
        "python": Side("python", PORTS["python"], python, "/"),
        "copyparty": Side("copyparty", PORTS["copyparty"], copyparty, "/10k/"),
    }


def run_oha(args: list[str]) -> dict:
    started = time.monotonic()
    result = subprocess.run(
        ["oha", "--no-tui", *args],
        text=True,
        capture_output=True,
        timeout=300,
    )
    elapsed = time.monotonic() - started
    output = result.stdout + "\n" + result.stderr
    rps = re.search(r"Requests/sec:\s+([0-9.]+)", output)
    data = re.search(r"Total data:\s+([0-9.]+)\s+(\w+)", output)
    statuses = {
        int(code): int(count)
        for code, count in re.findall(r"\[(\d{3})\]\s+(\d+)\s+responses", output)
    }
    errors = 0
    error_section = output.split("Error distribution:", 1)
    if len(error_section) == 2:
        errors = sum(
            int(count)
            for count in re.findall(r"\[[^\]]*\]\s+(\d+)\s+errors", error_section[1])
        )
    return {
        "rps": float(rps.group(1)) if rps else None,
        "statuses": statuses,
        "errors": errors,
        "elapsed_s": elapsed,
        "data": data.groups() if data else None,
        "ok": result.returncode == 0 and rps is not None and errors == 0,
    }


def bench_workload(
    name: str,
    url_path: str,
    header: str | None,
    args: list[str],
    runs: int,
    side_names: list[str] | None = None,
) -> dict:
    all_sides = build_sides()
    sides = {
        key: side
        for key, side in all_sides.items()
        if side_names is None or key in side_names
    }
    for side in sides.values():
        side.start()
    results: dict[str, list[dict]] = {name: [] for name in sides}
    memory: dict[str, dict] = {}
    try:
        for side in sides.values():
            assert side.health
        # Warm every side once with a short run.
        for side in sides.values():
            warm = [f"{side.base}{url_path}", "-z", "1s", "-c", "4"]
            if header:
                warm.extend(["-H", header])
            run_oha(warm)
        order = list(sides)
        for rep in range(runs):
            rotated = order[rep % len(order):] + order[: rep % len(order)]
            for name in rotated:
                side = sides[name]
                query = [f"{side.base}{url_path}"]
                if header:
                    query.extend(["-H", header])
                query.extend(args)
                result = run_oha(query)
                result["rep"] = rep
                results[name].append(result)
            print(f"  {name}: rep {rep + 1}/{runs} complete", flush=True)
        for name, side in sides.items():
            assert side.pid
            values = []
            # Sample RSS during a short small-file load on every side.
            proc = subprocess.Popen(
                ["oha", "--no-tui", f"{side.base}/hello.txt", "-z", "4s", "-c", "64"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            while proc.poll() is None:
                value = rss_mb(side.pid)
                if value:
                    values.append(value)
                time.sleep(0.1)
            proc.wait()
            memory[name] = {
                "rss_after_runs_mb": rss_mb(side.pid),
                "rss_sampled_max_mb": max(values) if values else rss_mb(side.pid),
                "startup_ms": side.startup_ms,
            }
    finally:
        for side in sides.values():
            side.stop()
    summary = {}
    for name, reps in results.items():
        ok = [rep for rep in reps if rep["ok"]]
        rps_values = [rep["rps"] for rep in ok if rep["rps"] is not None]
        summary[name] = {
            "runs": len(reps),
            "ok_runs": len(ok),
            "median_rps": round(statistics.median(rps_values), 1) if rps_values else None,
            "min_rps": round(min(rps_values), 1) if rps_values else None,
            "max_rps": round(max(rps_values), 1) if rps_values else None,
            "errors": sum(rep["errors"] for rep in reps),
            "statuses": [rep["statuses"] for rep in reps],
            "memory": memory.get(name),
        }
    return summary


def main() -> int:
    global DATA
    parser = argparse.ArgumentParser()
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--duration", type=int, default=5)
    parser.add_argument("--only", choices=["small", "dir", "dirjson", "large"], action="append")
    parser.add_argument("--data", type=Path, default=DATA)
    args = parser.parse_args()
    DATA = args.data
    if not RUST_BIN.exists():
        raise SystemExit("build target/release/xwing first")
    if not (DATA / "big.bin").exists():
        raise SystemExit(f"run benchmark/prepare.sh {DATA} first")

    workloads = {
        "small": (
            "/hello.txt",
            None,
            ["-z", f"{args.duration}s", "-c", "100"],
        ),
        "dir": (
            "/10k/",
            "Accept: text/html",
            ["-n", "10", "-c", "5"],
        ),
        "dirjson": (
            "/10k/",
            f"Accept: {DIR_JSON}",
            ["-n", "10", "-c", "5"],
        ),
        "large": (
            "/big.bin",
            None,
            ["-n", "8", "-c", "2", "-t", "120s"],
        ),
    }
    selected = args.only or list(workloads)
    report = {
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "host": {
            "cpu": subprocess.check_output(["sysctl", "-n", "hw.model"], text=True).strip(),
            "cores": os.cpu_count(),
            "load": os.getloadavg(),
        },
        "data": str(DATA),
        "runs": args.runs,
        "workloads": {},
    }
    startup = {}
    for name, side in build_sides().items():
        samples = []
        for _ in range(5):
            side.start()
            if side.startup_ms is not None:
                samples.append(side.startup_ms)
            side.stop()
        startup[name] = {
            "median_ms": round(statistics.median(samples), 1) if samples else None,
            "min_ms": round(min(samples), 1) if samples else None,
            "max_ms": round(max(samples), 1) if samples else None,
        }
    report["startup"] = startup

    for name in selected:
        url, header, oha_args = workloads[name]
        print(f"\n[{name}] {url}", flush=True)
        side_names = ["rust", "python"] if name == "dirjson" else None
        summary = bench_workload(
            name, url, header, oha_args, args.runs, side_names=side_names
        )
        if name == "large":
            for values in summary.values():
                if values["median_rps"]:
                    values["median_mib_s"] = round(values["median_rps"] * 512, 1)
        report["workloads"][name] = summary

    RESULTS_JSON.write_text(json.dumps(report, indent=2) + "\n")
    md = ["# Local benchmark results", "", f"Generated {report['generated_at']} on {report['host']['cpu']} ({report['host']['cores']} cores), load {', '.join(f'{value:.2f}' for value in report['host']['load'])}.", "", "Loopback only; see benchmark/README.md for method. Error requests count real HTTP errors; oha deadline aborts are not failures.", ""]
    md.append("## Startup (median of 5 cold starts)")
    md.append("")
    md.append("| server | median ms | range |")
    md.append("| --- | ---: | ---: |")
    for server, values in report["startup"].items():
        md.append(f"| {server} | {values['median_ms']} | {values['min_ms']}..{values['max_ms']} |")
    md.append("")
    for name, summary in report["workloads"].items():
        md.append(f"## {name}")
        md.append("")
        md.append("| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |")
        md.append("| --- | ---: | ---: | ---: | ---: | ---: |")
        for server, values in summary.items():
            mem = values.get("memory") or {}
            md.append(
                f"| {server} | {values['median_rps']} | {values['min_rps']}..{values['max_rps']} | "
                f"{values['errors']} | {mem.get('rss_after_runs_mb', 'n/a')} | "
                f"{mem.get('rss_sampled_max_mb', 'n/a')} |"
            )
        if any(values.get("median_mib_s") for values in summary.values()):
            md.append("")
            md.append("Large workload throughput (each request is 512 MiB):")
            md.append("")
            md.append("| server | median MiB/s |")
            md.append("| --- | ---: |")
            for server, values in summary.items():
                md.append(f"| {server} | {values.get('median_mib_s', 'n/a')} |")
        md.append("")
    RESULTS_MD.write_text("\n".join(md) + "\n")
    print(f"\nwrote {RESULTS_JSON} and {RESULTS_MD}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
