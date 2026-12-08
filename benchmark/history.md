# Directional measurements from the build

These are one-run observations made while changing the implementation. They are
not part of the five-run comparison in `RESULTS.md`, but they explain why the
changes were kept.

## Untyped bootstrap to typed bootstrap

Before the bootstrap was typed, ten concurrent 10k-entry HTML/JSON listings
retained about **239 MB** RSS and measured **124.8 req/s** in a single run.
After replacing per-entry `serde_json::Value` maps with typed structs, the
same check reported about **100-109 MB** and **122-128 req/s**. The memory drop
was the reason to keep the change; throughput was already in the same range.

Command shape:

```bash
oha --no-tui -z 3s -c 10 -H 'Accept: application/vnd.xwing.directory+json' \
  http://127.0.0.1:9211/10k/
ps -o rss= -p <server pid>
```

## Userspace body to sendfile

Before the sendfile transport, one warm `curl` GET of the 512 MiB file measured
about **3.44 GB/s** through the userspace `ReaderStream` path. After adding the
per-connection sendfile transport, the same single request measured about
**14.5 GB/s**. The five-run harness has ranged from roughly 11 to 26 GiB/s
depending on connection count and host load; the final two-connection run is
26.5 GiB/s, with a range that overlaps copyparty's.

Command shape:

```bash
curl -sS -o /dev/null -w '%{speed_download} %{size_download}\n' \
  http://127.0.0.1:9211/big.bin
```

Byte-level correctness was checked separately with a full-file `cmp` and a
range `cmp`, and is reproducible with `benchmark/verify.sh`.

## Compression threshold

A gzip check on the 32 B file showed the server paying gzip setup for a
response smaller than the header. After skipping compression below 1 KiB, a
single five-second run rose from about **51.5k** to **67.7k req/s**; the final
five-run median is **64.5k**. The commit keeps compression for HTML, JSON, and
text responses at or above 1 KiB.

## Caveat

These numbers were taken on the same 12-core host under varying load. Treat
them as directional evidence for a design choice, not as benchmark results to
quote. The reproducible comparison is archived on the `python` branch.
