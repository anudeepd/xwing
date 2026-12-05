# X-wing (Rust core)

A drop-in Rust implementation of the X-wing server. It keeps the existing
browser UI, WebDAV surface, `users.yaml` format, resumable upload protocol, and
trash format, then replaces the Python request path with one binary
built on Tokio, Hyper, and Axum.

**Status:** production-candidate core, with the gaps listed in
[`docs/parity.md`](docs/parity.md). The Python server remains the reference; its
original README is preserved as [`README.python.md`](README.python.md).

## What is here

- Browser file browser, uploads, downloads, editor, bulk actions, admin console
- WebDAV `GET`, `HEAD`, `PUT`, `DELETE`, `OPTIONS`, `PROPFIND`, `MKCOL`, `COPY`,
  `MOVE`, `LOCK`, `UNLOCK`
- Range requests, ETags, `If-None-Match`, `If-Modified-Since`, `If-Range`
- Resumable uploads with SHA-256 on every window, durable manifests, restart
  recovery, multipart fallback, and overlap retry verification
- Per-user read/write/delete permissions loaded from `users.yaml`; edits apply
  without a restart
- Recoverable trash, undo, admin restore and purge
- SQLite activity audit and admin audit views
- ZIP downloads for folders and selections
- Optional zero-copy `sendfile(2)` on Linux, macOS, iOS, and FreeBSD
- Embedded frontend assets and templates: one binary, no runtime asset path
- Graceful shutdown, connection cap, health/readiness, Prometheus metrics

## Build and run

```bash
cargo build --release
./target/release/xwing serve --root /path/to/serve
```

Open `http://127.0.0.1:8989`.

```bash
./target/release/xwing serve \
  --root /data \
  --users-config /etc/xwing/users.yaml \
  --admin-user alice \
  --trusted-auth-proxy 127.0.0.1/32 \
  --host 127.0.0.1 --port 8989 --no-open
```

The local listener is HTTP/1.1 and has no TLS. Put TLS and HTTP/2 at the reverse
proxy, as the Python deployment does. See [`docs/operations.md`](docs/operations.md).

### CLI compatibility

The common `xwing serve` flags are supported:

`--root`, `--host`, `--port`, `--open/--no-open`, `--max-upload-gb`,
`--max-chunk-mb`, `--upload-concurrency`, `--max-chunks`,
`--session-ttl-minutes`, `--require-auth`, `--users-config`, `--admin-user`,
`--user-header`, `--trusted-auth-proxy`, `--ldap-config`,
`--auth-idle-timeout`, `--audit-db`, `--log-file`.

`xwing audit` and `xwing audit purge` read and purge the same SQLite schema as
Python X-wing.

`--reload` is accepted but is a no-op: code reload is not useful for a compiled
binary, and `users.yaml` already hot-reloads.

## Compatibility

- The built frontend in `assets/static` is the current X-wing frontend.
- The `users.yaml` compact and verbose formats are unchanged.
- Upload manifests (`version: 2`) and the `.xwing-uploads` layout are compatible.
- Trash uses the same `.xwing-trash/.index.json` record shape as Python X-wing,
  so a cutover can still restore items deleted by the Python server.
- WebDAV clients see the same methods and status codes.
- The admin JSON shapes match the current admin bundle.

## Measured performance

Interleaved loopback runs, five runs per side, 12-core `Mac18,5`, 16 GB,
Linux/macOS page cache warm. Full method and caveats in
[`benchmark/README.md`](benchmark/README.md).

| workload | Rust | Python X-wing | copyparty | Rust vs Python | Rust vs copyparty |
| --- | ---: | ---: | ---: | ---: | ---: |
| 32 B GET, c=100 | 64,547 req/s | 2,196 req/s | 7,393 req/s | 29x | 8.7x |
| 10k-entry HTML listing, c=5 | 115 req/s | 0.6 req/s | 13.3 req/s | 192x | 8.6x |
| 512 MiB GET, c=2 | 27,136 MiB/s | 461 MiB/s | 24,064 MiB/s | 59x | about equal |
| 256 MiB PUT, median | 2,084 MiB/s | 1,034 MiB/s | n/a | 2.0x | n/a |
| RSS, small-file load | 16 MB | 96 MB | 45 MB | 6.1x less | 2.9x less |
| cold start, median | 59 ms | 171 ms | 210 ms | 2.9x | 3.5x |

The large-file result changed after the zero-copy work: the userspace body path
measured about 3.4 GiB/s in the one-run build check; adding a `sendfile(2)`
transport moved the five-run median to about 26.5 GiB/s at two connections.
The request-rate range overlaps copyparty's (46.2..55.5 vs 44.0..56.3 req/s),
so this run does not establish a large-file winner. Small-file and directory-listing paths
are substantially faster.

## Honest limits

- A single process cannot serve millions of authenticated users by itself. The
  measured numbers are an origin node, not a capacity promise. Scale with a
  load balancer, read replicas, and a CDN; see [`docs/operations.md`](docs/operations.md).
- In-process LDAPGate middleware is not reproduced. Use LDAPGate's standalone
  reverse-proxy mode in front of this binary. Startup fails closed if
  `--ldap-config` is supplied without a `--trusted-auth-proxy`. This is also how
  the Python app is commonly deployed.
- Upload sessions and the trash index are node-local. Writes need a single owner
  per storage root, or a shared session/trash store that is not part of this
  change.
- HTTP/1.1 only on the backend, because the sendfile transport replaces plain
  body bytes.
- Error pages include node, process, mode, access, and requirement details for
  filesystem denials.
- Generic audit captures bounded JSON/text bodies and redacts password/token
  fields. It does not capture binary request bodies.
- Some OS failure branches are not line-covered. The measured line coverage and
  the full behavior matrix are in [`docs/testing.md`](docs/testing.md).

## Development

```bash
cargo fmt --check
cargo clippy --all-targets
cargo test
```

The test suite includes 72 unit tests, 13 live HTTP tests, and 5 CLI process
tests. It covers browser JSON/HTML, ranges and conditionals, PUT, editor,
delete/restore, WebDAV, resumable binary and multipart uploads, permission
reload, traversal rejection, admin users/metrics/activity/trash, audit body
capture, trash restart, and sendfile-backed files over 64 KiB. See
[docs/testing.md](docs/testing.md) for the full matrix and coverage gate.

An optional browser smoke against a running instance:

```bash
PLAYWRIGHT_PATH=/path/to/playwright/index.mjs \
  BASE_URL=http://127.0.0.1:8991 SMOKE_USER=alice SMOKE_UPLOAD=1 \
  node scripts/ui-smoke.mjs
```

`benchmark/verify.sh` checks full-file and range bytes, gzip listing, and a small
download against the release binary.

## License

MIT, same as X-wing.
