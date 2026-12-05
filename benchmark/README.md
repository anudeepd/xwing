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
  `Accept: text/html`; `dirjson` requests the X-wing JSON API only. Both use a
  fixed 10 requests at five connections, not a duration deadline, because the
  Python response can take seconds.
- copyparty's JSON is a different protocol, so it is not run for `dirjson`.
- The `large` workload is eight 512 MiB GETs at two connections. Four
  connections made the loopback result too noisy; two is the stable point.

Host: 12-core `Mac18,5`, 16 GB, macOS. Load at the final run was 2.80, 3.12,
3.08. The host load is reported with the results; the interleaving is what keeps
the comparison fair.

## Final results

Generated `2026-12-05T14:49:29Z`. Full JSON in `results.json`. Runtime code was unchanged by the later test and documentation commits.

### Startup, median of five cold starts

| server | median ms | range |
| --- | ---: | ---: |
| rust | 59.5 | 56.7..506.8 |
| python | 173.8 | 173.1..333.8 |
| copyparty | 152.5 | 132.7..207.7 |

### Small file and listing

| workload | server | median req/s | range | errors | RSS after runs | RSS sampled max |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 32 B GET, c=100 | rust | 64,099 | 62,462..67,320 | 0 | 16.7 MB | 16.7 MB |
| | python | 2,271 | 2,266..2,277 | 0 | 99.9 MB | 99.9 MB |
| | copyparty | 7,248 | 7,242..7,258 | 0 | 59.2 MB | 59.3 MB |
| 10k HTML, c=5, n=10 | rust | 121.3 | 110.1..123.3 | 0 | 61.6 MB | 61.6 MB |
| | python | 0.8 | 0.5..0.9 | 0 | 146.3 MB | 151.2 MB |
| | copyparty | 13.5 | 13.2..15.8 | 0 | 140.1 MB | 140.2 MB |
| 10k JSON, c=5, n=10 | rust | 124.4 | 109.0..127.3 | 0 | 54.9 MB | 54.9 MB |
| | python | 0.6 | 0.5..0.7 | 0 | 139.8 MB | 141.6 MB |

Ratios from medians:

- Small GET: 28.2x Python, 8.8x copyparty.
- 10k HTML: 152x Python, 9.0x copyparty.
- 10k JSON: 207x Python.
- Small-file RSS: 6.0x lower than Python, 3.5x lower than copyparty.
- Cold start: 2.9x faster than Python, 2.6x faster than copyparty.

### Large file

Each request is 512 MiB.

| server | median req/s | range | median MiB/s | errors |
| --- | ---: | ---: | ---: | ---: |
| rust | 52.7 | 44.6..52.7 | 26,982 | 0 |
| python | 0.9 | 0.7..0.9 | 461 | 0 |
| copyparty | 45.9 | 45.6..54.6 | 23,501 | 0 |

Rust is 59x Python. The Rust and copyparty ranges overlap, so this run does not
establish a large-file winner; both are in the kernel-copy/loopback range.

### Upload

`benchmark/upload.py`, single PUT of 256 MiB, five runs per side:

| server | median MiB/s | range |
| --- | ---: | ---: |
| rust | 1,925 | 1,679..1,984 |
| python | 1,015 | 963..1,036 |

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
  [`history.md`](history.md). At two connections the five-run median is about
  26.9 GiB/s, but the run-to-run range overlaps copyparty's. Both are bounded by
  loopback and memory bandwidth; the wide spread means the large-file result is
  directionally useful but not a ranked win.
- **Upload**: Rust streams the request into a staging file, fsyncs it before
  crediting the range, and renames. Python does the same through `anyio` worker
  threads and `pwrite`; the thread hop and Python loop show up as roughly half
  the throughput.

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
- Do not quote the 26.9 GiB/s figure as internet throughput. It is a warm
  loopback measurement.
