# Benchmark method

This is a loopback origin benchmark, not a capacity guarantee. It answers three
questions:

1. How much CPU and memory does each implementation spend per request?
2. Does the Rust path actually move file bytes, including ranges and keep-alive?
3. Which part of each result is the limiter?

## Corpus

`benchmark/prepare.sh` creates `/tmp/xwing-bench-data`:

- `hello.txt`: 32 B
- `10k/`: 10,000 files named `f00000.txt` through `f09999.txt`, one byte each
- `big.bin`: 512 MiB of zeros
- `upload.bin`: 256 MiB of zeros, created by `benchmark/upload.py`
- `128k.bin` and `text1m.txt`: added during sendfile/compression checks

The 512 MiB file is larger than page cache on a cold boot but warm after the
first request. Every server sees the same warm file. This measures the HTTP and
copyless path, not cold disk.

## Servers

- Rust: `target/release/xwing serve --root /tmp/xwing-bench-data --port 9201 --no-open`
- Python X-wing: `uv run --project . --python 3.12 xwing serve --root /tmp/xwing-bench-data --host 127.0.0.1 --port 9202 --no-open`
- copyparty 1.20.29 from source:
  `uv run --python 3.12 --with jinja2 python -m copyparty -p 9203 -i 127.0.0.1 -v /tmp/xwing-bench-data::r -q --no-crt --http-only --no-thumb -nw`

All three run as single processes. No side is given a multi-worker deployment
because the X-wing reference deployment is one uvicorn process.

## Procedure

```bash
./benchmark/prepare.sh
python3 benchmark/run.py --runs 5 --duration 5
python3 benchmark/upload.py
```

- `oha 1.17.0` drives requests.
- Each side is warmed for one second before measurement.
- Runs alternate side order each repetition.
- Medians and full min/max ranges are reported.
- The driver counts HTTP errors. `oha` in-flight aborts at a duration deadline
  are expected and are not counted as failures.
- RSS is sampled from `ps` after the workload and while a separate four-second
  small-file load runs.
- Startup is the median of five cold starts measured to the health endpoint.
- The `dir` workload requests the 10,000-entry listing as HTML with
  `Accept: text/html`; `dirjson` requests the X-wing JSON API only. copyparty's
  JSON is a different protocol, so it is not shown for `dirjson`.
- The `large` workload is eight 512 MiB GETs at four connections.

Host: 12-core `Mac18,5`, 16 GB, macOS. Load at the final run was 4.27, 6.28,
5.50, so the absolute numbers are conservative and the interleaving is what
keeps the comparison fair.

## Final results

Generated `2026-12-05T13:47:15Z`. Full JSON in `results.json`.

### Startup, median of five cold starts

| server | median ms | range |
| --- | ---: | ---: |
| rust | 56.1 | 54.0..61.3 |
| python | 172.5 | 171.2..233.2 |
| copyparty | 134.8 | 133.6..196.3 |

### Small file and listing

| workload | server | median req/s | range | errors | RSS after runs | RSS sampled max |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 32 B GET, c=100 | rust | 64,509 | 64,002..67,125 | 0 | 16.3 MB | 16.3 MB |
| | python | 2,270 | 2,268..2,283 | 0 | 101.7 MB | 101.7 MB |
| | copyparty | 7,496 | 7,486..7,502 | 0 | 59.1 MB | 59.2 MB |
| 10k HTML, c=10 | rust | 120.9 | 117.1..123.3 | 0 | 108.8 MB | 108.8 MB |
| | python | 2.0 | 2.0..2.0 | 0 | 383.8 MB | 383.8 MB |
| | copyparty | 9.6 | 9.6..10.0 | 0 | 200.6 MB | 200.7 MB |
| 10k JSON, c=10 | rust | 125.3 | 118.7..127.1 | 0 | 93.2 MB | 93.2 MB |
| | python | 2.0 | 2.0..2.0 | 0 | 378.7 MB | 378.6 MB |

Ratios from medians:

- Small GET: 28.4x Python, 8.6x copyparty.
- 10k HTML: 60x Python, 12.6x copyparty.
- 10k JSON: 63x Python.
- Small-file RSS: 6.2x lower than Python, 3.6x lower than copyparty.
- Cold start: 3.1x faster than Python, 2.4x faster than copyparty.

### Large file

Each request is 512 MiB.

| server | median req/s | range | median MiB/s | errors |
| --- | ---: | ---: | ---: | ---: |
| rust | 37.4 | 33.3..39.1 | 19,149 | 0 |
| python | 1.0 | 0.8..1.0 | 512 | 0 |
| copyparty | 43.7 | 42.8..48.5 | 22,374 | 0 |

Rust is 37x Python and 0.86x copyparty on this workload.

### Upload

`benchmark/upload.py`, single PUT of 256 MiB, five runs per side:

| server | median MiB/s | range |
| --- | ---: | ---: |
| rust | 1,992 | 1,931..2,063 |
| python | 1,058 | 1,040..1,066 |

Both files compared byte-for-byte with the source.

## What limits each number

- **Small GET**: the Rust result is HTTP parse, routing, header build, and a
  small `write` per request. 64.5k/s over 12 cores is about 5.4k/s per core,
  or roughly 185 µs of core time per request. The load generator and loopback
  stack are active at this rate. Python is bound by the single uvicorn process
  and the GIL; copyparty is bound by its Python request path.
- **Directory listing**: the Rust path performs 10,000 `stat`s, edits the
  editable cache, and serializes a roughly 2 MB response ten times concurrently.
  It is CPU and allocator bound, not disk bound. Python is GIL-bound and retains
  far more per-request state. The typed bootstrap cut retained RSS from about
  239 MB to about 109 MB in the one-run build check recorded in
  [`history.md`](history.md); the five-run final is 108.8 MB.
- **Large GET**: this is a kernel `sendfile(2)` path. The first Rust version
  streamed userspace buffers at about 3.4 GiB/s in the one-run check in
  [`history.md`](history.md). The sendfile transport moved the five-run median to
  about 19 GiB/s. The gap to copyparty's 22 GiB/s is the remaining header
  write plus per-frame overhead; both are bounded by loopback and memory
  bandwidth, not by file size.
- **Upload**: Rust streams the request into a staging file and renames. Python
  does the same through `anyio` worker threads and `pwrite`; the thread hop and
  Python loop show up as roughly half the throughput.

## Correctness checks the benchmark cannot give you

- `curl` full download and `cmp` against `big.bin` (match).
- `Range: bytes=100000000-100000099` and `cmp` against the same slice (match).
- Keep-alive multiple large responses through `oha` (8/8 200s).
- gzip listing decompresses; a >64 KiB text file is not compressed on the
  sendfile path.
- The live test suite downloads a 256 KiB file through the sendfile path and
  compares every byte.

## Reproduce and caveats

- Numbers move with host load. Always rerun beside the comparison, not from this
  table alone.
- Loopback bypasses NICs, TLS, and real client latency. Production capacity is
  lower and is bounded by the proxy and network.
- The Python and copyparty processes are not tuned beyond their normal CLI
  deployment. That is the reference as shipped.
- Do not quote the 19 GiB/s figure as internet throughput. It is a warm
  loopback measurement.
