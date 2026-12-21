<p align="center">
  <img src="https://raw.githubusercontent.com/anudeepd/xwing/main/assets/logo.svg" alt="X-wing" width="120"/>
</p>

<h1 align="center">X-wing</h1>

<p align="center">A self-contained file server and WebDAV endpoint. One Rust binary with the browser UI, LDAP authentication, audit log, resumable uploads, and trash embedded.</p>

**Status.** Production-candidate. The behavior matrix and remaining limits are in [`docs/testing.md`](docs/testing.md) and [`docs/parity.md`](docs/parity.md). The pre-Rust implementation is archived on the `python` branch.

## Features

- **WebDAV server.** Mount X-wing as a drive on Windows, macOS, and Linux. It supports `GET`, `HEAD`, `PUT`, `DELETE`, `OPTIONS`, `PROPFIND`, `MKCOL`, `COPY`, `MOVE`, `LOCK`, and `UNLOCK`.
- **Resumable uploads.** Every window carries a SHA-256 digest. Durable manifests survive a restart. The browser falls back to multipart or WebDAV `PUT` when a proxy rejects raw bodies.
- **Browser file browser.** Drag-and-drop upload, folder creation, ZIP download, delete, and restore.
- **In-browser editor.** A CodeMirror editor for common text and code files.
- **Per-user access control.** `users.yaml` grants independent `read`, `write`, and `delete` permissions. Edits apply without a restart.
- **Embedded LDAP and Active Directory authentication.** Login form, signed sessions, WebDAV Basic auth, allowlist and group checks, referral chasing, rate limits, and idle timeout.
- **Recoverable trash.** Undo, admin restore, and purge with a Python-compatible index.
- **Audit log.** SQLite activity audit with admin filters and retention purge.
- **ZIP downloads.** Folder and selection archives with entry and byte limits.
- **Fast transfers.** Zero-copy `sendfile(2)` on Linux, macOS, iOS, and FreeBSD. Range requests, ETags, and conditional requests are supported.
- **Single binary.** The frontend assets and templates are embedded at compile time. No runtime asset path or CDN is required.
- **Operations.** Graceful shutdown, a connection cap, health and readiness endpoints, and Prometheus metrics.

## Install

The published wheel is platform-specific. It carries the binary and the embedded frontend, has no Python runtime dependencies, and puts `xwing` on `PATH`. On Windows it installs `xwing.exe`.

```bash
pip install xwing
xwing serve --root /data
```

Every wheel includes LDAP. The runtime config decides whether authentication is active.

Build the wheel locally with maturin:

```bash
python3 -m pip install "maturin>=1.14,<2"
maturin build --release -o dist
pip install dist/xwing-*.whl
```

`bun scripts/smoke-wheel.mjs dist [--ldap]` installs a built wheel into a throwaway venv and checks the CLI, health endpoint, embedded UI, and login redirect.

### Build from source

```bash
cargo build --release --features ldap
./target/release/xwing serve --root /path/to/serve
```

On Windows, use the same command with the `.exe` suffix:

```powershell
cargo build --release --features ldap
.\target\release\xwing.exe serve --root C:\data --no-open
```

## Usage

```bash
xwing serve --root /path/to/serve
```

X-wing opens `http://127.0.0.1:8989` in your browser by default. Pass `--no-open` to skip that. The local listener speaks HTTP/1.1 without TLS. Terminate TLS and HTTP/2 at a reverse proxy. See [`docs/operations.md`](docs/operations.md).

A more complete command:

```bash
xwing serve \
  --root /data \
  --users-config /etc/xwing/users.yaml \
  --admin-user alice \
  --require-auth \
  --trusted-auth-proxy 127.0.0.1/32 \
  --host 127.0.0.1 --port 8989 --no-open
```

### Options

Run `xwing serve --help` for the full list. The common options are:

```
--root PATH                Root directory to serve. [required]
--host TEXT                Bind host. [default: 127.0.0.1]
--port INTEGER             Bind port. [default: 8989]
--open / --no-open         Open the browser on startup. [default: open]
--max-upload-gb FLOAT      Maximum upload size in GB. [default: 10]
--max-chunk-mb INTEGER     Maximum upload window in MB. [default: 16]
--upload-concurrency INT   Maximum parallel windows per file. [default: 2]
--max-chunks INTEGER       Maximum chunks and archive entries. [default: 10000]
--session-ttl-minutes INT  Upload session expiry in minutes. [default: 60]
--require-auth             Require authentication from a trusted header or embedded LDAP.
--users-config FILE        YAML file with per-user read, write, and delete permissions.
--admin-user USER          LDAP username allowed to use the admin console. Repeatable.
--user-header TEXT         Header carrying the authenticated username. [default: X-Forwarded-User]
--trusted-auth-proxy CIDR  Trusted proxy IP/CIDR for the user header and forwarded scheme. Repeatable.
--ldap-config FILE         LDAPGate-compatible YAML config. [env: XWING_LDAP_CONFIG]
--auth-idle-timeout INT    Frontend session idle timeout in seconds. Overrides the value from --ldap-config.
--audit-db FILE            SQLite audit database path.
--log-file FILE            Append application logs to this file.
```

### WebDAV mount examples

**Linux (DAVfs2):**

```bash
sudo mount.davfs http://localhost:8989 /mnt/xwing -o username=<user>
```

**macOS:**

```bash
open http://localhost:8989
# Or mount: Finder → Go → Connect to Server → http://localhost:8989
```

**Windows (native WebDAV):**

```
net use Z: \\localhost@8989\DavWWWRoot /persistent:yes
```

Windows' built-in WebDAV client enforces the WebClient service policy. By default, `BasicAuthLevel` is `1`, which allows Basic authentication only for HTTPS WebDAV sites. Put X-wing behind HTTPS and enable embedded LDAP. Windows Explorer can then use the normal username and password prompt because X-wing provides the Basic auth challenge Windows expects.

Without LDAP, Windows Explorer can connect only as anonymous. That works for read-only access, or for writes only if `users.yaml` grants write permission to `"*"`. X-wing does not provide its own username and password Basic auth prompt in no-LDAP mode.

Setting `BasicAuthLevel` to `2` enables Basic authentication over HTTP too. It requires administrator access to `HKLM\SYSTEM\CurrentControlSet\Services\WebClient\Parameters` and sends credentials in clear text. Prefer HTTPS with LDAP or a WebDAV-capable client such as [WinSCP](https://winscp.net/).

### Resumable uploads

The protocol tracks committed byte ranges, not chunk indices. A client can change its window size mid-upload and retry any range. Every chunk carries a SHA-256 digest. The server credits a range only after the bytes match, and a staged manifest survives a server restart.

The browser starts with a 4 MiB typed `POST` canary. If a corporate proxy drops that request, the same bytes are retried as a multipart upload and then as a WebDAV `PUT`. The transport that works is kept for the rest of the file. Clean canaries grow the window to the configured ceiling. A 413 or repeated transport drop shrinks the window and concurrency instead of failing the file.

```bash
# 1. Init session. upload_key makes a retry return the same session.
curl -X POST http://localhost:8989/_upload/init \
  -H "Content-Type: application/json" \
  -d '{"upload_key": "client-stable-key", "filename": "big.iso", "size": 3221225472, "dir": "/", "fingerprint": {"name": "big.iso", "size": 3221225472, "last_modified": 0}}'
# -> {"upload_id": "...", "ranges": [], "chunk_policy": {"initial_bytes": 4194304, "max_bytes": 16777216, "max_concurrency": 2}, ...}

# 2. Upload one verified window. Repeat for every missing range.
SHA=$(sha256sum range.part | cut -d' ' -f1)
LEN=$(wc -c < range.part)
curl -X POST "http://localhost:8989/_upload/<upload_id>/chunk?offset=0&sha256=$SHA&length=$LEN" \
  -H "Content-Type: application/octet-stream" \
  --data-binary @range.part
# -> {"received": 4194304, "ranges": [[0, 4194304]], "next_offset": 4194304}

# The same endpoint accepts multipart/form-data when a proxy rejects raw bodies.
curl -X POST "http://localhost:8989/_upload/<upload_id>/chunk?offset=4194304" \
  -F offset=4194304 -F length=$LEN -F sha256=$SHA -F file=@range.part

# 3. Ask what is still missing.
curl "http://localhost:8989/_upload/<upload_id>"

# 4. Publish the file. It succeeds only when [0, size) is complete.
curl -X POST http://localhost:8989/_upload/<upload_id>/complete

# 5. Or abandon the upload and remove the staged bytes.
curl -X DELETE http://localhost:8989/_upload/<upload_id>
```

Staged bytes live beside the destination as `.<name>.upload-part-<upload_id>` and are hidden from directory listings. Session manifests live in the hidden `.xwing-uploads` directory at the served root, so a process restart can resume from the bytes already committed. The destination changes only when `complete` succeeds. X-wing reclaims abandoned sessions after `--session-ttl-minutes`. X-wing removes a staging file when its owner is gone the next time it lists the directory.

If a reverse proxy sits in front of X-wing, set its request body limit above the upload window. For nginx, `client_max_body_size 32m` covers the 16 MiB window and multipart overhead. The repeatable fault matrix is in [`docs/upload-reliability-plan.md`](docs/upload-reliability-plan.md).

## Access control

Without `--users-config`, X-wing runs in local no-auth mode with read-only access. When a users config is present, unlisted users are denied unless you configure the `"*"` fallback.

```bash
xwing serve --root /data --users-config users.yaml
```

**Compact format:**

```yaml
users:
  alice: rwd     # read, write, delete
  bob: rw        # read and write, no delete
  charlie: r     # read only
  "*": r         # fallback for unlisted users. Omit to deny.
```

**Verbose format:**

```yaml
users:
  alice:
    read: true
    write: true
    delete: true
```

Verbose defaults when omitted: `read: true`, `write: false`, `delete: false`. Values must be `true` or `false`.

| Flag | Grants |
| --- | --- |
| `r` | Browse directories and download files. `GET`, `HEAD`, `PROPFIND`. |
| `w` | Upload files, create directories, and copy. `PUT`, `MKCOL`, `COPY`. |
| `d` | Delete files and undo a delete. `DELETE`, restore. `MOVE` needs `w` and `d`. `COPY` or `MOVE` onto an existing item also needs `d` because the replaced item goes to the trash. |

X-wing reloads the config file when it changes on disk. You do not need to restart the server.

### Admin console

Configure admin identities separately from `users.yaml`:

```bash
xwing serve --root /data \
  --users-config users.yaml \
  --ldap-config ldapgate.yaml \
  --admin-user alice \
  --admin-user ops
```

Admin access requires an authenticated embedded LDAP session or a trusted proxy identity. A username must be listed with `--admin-user` or `XWING_ADMIN_USERS`. User permission files cannot grant administrator access.

For trusted header mode, use `--require-auth` and `--trusted-auth-proxy` instead of `--ldap-config`:

```bash
xwing serve --root /data --require-auth \
  --users-config users.yaml \
  --trusted-auth-proxy 127.0.0.1 \
  --admin-user alice
```

The console provides:

- Per-user read, write, and delete access management.
- LDAP user allowlist synchronization when embedded LDAP is enabled. The admin API rewrites `ldap.allowed_users` and applies the change live unless `manage_ldap_allowlist: false` is set.
- Audit activity with user and date filters, status, paths, timing, active-user counts, and retention purge.
- Storage and usage summary.
- Recoverable trash with restore and permanent deletion.

Admin configuration is not editable from the console. LDAP connection settings remain in `ldapgate.yaml`.

## LDAP and Active Directory authentication

X-wing supports two identity modes. Choose one.

### Embedded LDAP

Build X-wing with `--features ldap`. The published wheel already includes it. Set `--ldap-config` or `XWING_LDAP_CONFIG` to activate the in-process middleware. There is no separate LDAPGate process or reverse proxy hop.

```bash
xwing serve --root /data --users-config users.yaml --ldap-config ldapgate.yaml
```

[`deploy/ldapgate.yaml.example`](deploy/ldapgate.yaml.example) is a starting template. The key settings:

```yaml
ldap:
  url: ldaps://dc.example.com:636
  bind_dn: CN=svc-xwing,CN=Users,DC=example,DC=com
  bind_password: "replace-with-the-service-password"
  base_dn: DC=example,DC=com
  user_filter: "(sAMAccountName={username})"
  group_dn: CN=xwing-users,CN=Users,DC=example,DC=com
  tls_validate: REQUIRED

proxy:
  # Generate with: openssl rand -base64 48
  secret_key: "u7Qm2xK9pR4sT8vW6yC3nH5jF1dL0aZb"
  session_ttl: 3600
  idle_timeout: 900
  secure_cookies: true
  trusted_proxies: ["127.0.0.1/32"]
  static_paths: ["/static", "/favicon.svg", "/favicon.ico"]
  # Optional shared state for multiple xwing processes.
  revocation_path: /var/lib/xwing/revoked.json
  rate_limit_state_path: /var/lib/xwing/rate.json
```

Browsers get the login form and a signed session cookie. WebDAV clients get a `401` Basic challenge and use their LDAP credentials. The middleware strips client-supplied user headers, `Authorization`, and `X-Forwarded-*` before it forwards the authenticated username. It applies `ldap.allowed_users` and `ldap.group_dn`, enforces `proxy.idle_timeout`, and rate-limits failed logins by IP and username.

Set `secure_cookies: false` only for plain HTTP development. When it is true, every request must arrive with `X-Forwarded-Proto: https` from a trusted proxy. `--auth-idle-timeout` overrides `proxy.idle_timeout`, and the value must not exceed `proxy.session_ttl`. `XWING_LDAP_CONFIG` is the environment fallback for `--ldap-config`.

### Trusted reverse proxy

If another proxy already authenticates the user, run X-wing with `--require-auth` and at least one `--trusted-auth-proxy`:

```bash
xwing serve --root /data --require-auth \
  --users-config users.yaml \
  --trusted-auth-proxy 127.0.0.1/32 \
  --admin-user alice
```

X-wing reads the configured `--user-header` only from a direct peer in the trusted CIDR list. Do not combine the trusted header path with `--ldap-config`. The embedded user always wins when both are present.

See the [LDAPGate README](https://github.com/anudeepd/ldapgate) for the full config reference.

## Audit log

Authenticated deployments keep activity in SQLite. The default path is `~/.local/share/xwing/audit.db` on macOS and Linux, and `%LOCALAPPDATA%\xwing\audit.db` on Windows. X-wing enables the audit database when `--require-auth` or `--ldap-config` is set. Pass `--audit-db` to choose another path.

The log records the user, method, path, status, and timing. JSON and text request bodies are captured up to 16,000 bytes. Password and token fields are redacted. Large or binary bodies are metadata-only.

```bash
xwing audit --user alice
xwing audit purge --older-than 90
```

`xwing audit` and `xwing audit purge` read and purge the same SQLite schema as the archived Python implementation.

## Platforms

Release wheels cover Linux x86_64 and aarch64, macOS arm64 and x86_64, and Windows x86_64. Windows uses buffered file responses instead of `sendfile(2)`, Ctrl+C for shutdown, and operating-system ACL checks instead of POSIX mode bits. The embedded UI, WebDAV, uploads, LDAP, audit, and trash behave the same on every platform.

## Compatibility

- The `users.yaml` compact and verbose formats are unchanged.
- Upload manifests (`version: 2`) and the `.xwing-uploads` layout are compatible.
- Trash uses the same `.xwing-trash/.index.json` record shape. A cutover can still restore items deleted by the Python server.
- WebDAV clients see the same methods and status codes.
- The admin JSON shapes match the current admin bundle.
- `xwing audit` and `xwing audit purge` read and purge the same SQLite schema.
- `--reload` is accepted but does nothing. `users.yaml` already reloads without a restart.

## Measured performance

These loopback runs were measured against the archived Python implementation and copyparty. They are historical reference numbers, not a capacity promise. Five runs per side, 12-core `Mac18,5`, 16 GB, warm page cache, unauthenticated path. Full method and caveats in [`benchmark/README.md`](benchmark/README.md).

| workload | Rust | Python X-wing | copyparty | Rust vs Python | Rust vs copyparty |
| --- | ---: | ---: | ---: | ---: | ---: |
| 32 B GET, c=100 | 64,547 req/s | 2,196 req/s | 7,393 req/s | 29x | 8.7x |
| 10k-entry HTML listing, c=5 | 115 req/s | 0.6 req/s | 13.3 req/s | 192x | 8.6x |
| 512 MiB GET, c=2 | 27,136 MiB/s | 461 MiB/s | 24,064 MiB/s | 59x | about equal |
| 256 MiB PUT, median | 2,084 MiB/s | 1,034 MiB/s | n/a | 2.0x | n/a |
| RSS, small-file load | 16 MB | 96 MB | 45 MB | 6.1x less | 2.9x less |
| cold start, median | 59 ms | 171 ms | 210 ms | 2.9x | 3.5x |

## Limits

- A single process cannot serve millions of authenticated users by itself. The measured numbers are an origin node, not a capacity promise. Scale with a load balancer, read replicas, and a CDN. See [`docs/operations.md`](docs/operations.md).
- Unknown LDAPGate YAML keys are rejected. Standalone-only fields (`backend_url`, `listen_host`, `max_body_size`, and similar) are accepted and ignored so you can reuse an existing file.
- When `manage_ldap_allowlist` is true, the admin user list is the source of truth for `ldap.allowed_users`. With `group_dn`, the allowlist is an additional restriction. Set it false to keep group-only authorization.
- Upload sessions and the trash index are node-local. Use one writer per storage root, or a shared session and trash store. X-wing does not include a shared store.
- HTTP/1.1 only on the backend, because the sendfile transport replaces plain body bytes.
- Error pages include node, process, mode, access, and requirement details for filesystem denials.
- Generic audit captures bounded JSON and text bodies and redacts password and token fields. It does not capture binary request bodies.
- Coverage is 100% lines and 100% branches by source location. The gate unions counters across test binaries because `cargo-llvm-cov` counts the same source region once per binary that links it. The full behavior matrix is in [`docs/testing.md`](docs/testing.md).

## Development

```bash
cargo fmt --check
cargo clippy --all-targets --features ldap -- -D warnings
cargo test --release --features ldap
./scripts/coverage.sh
```

The Rust suite has 438 tests with `--features ldap`: 385 server unit tests, 15 server binary tests, 20 CLI process tests, and 18 live HTTP tests. Three browser smokes cover the listing, login template, and full-stack LDAP flow. The shared `ldapgate` crate runs its own 158 tests.

Frontend source lives in `frontend/src`. The shipped browser assets are the committed, fingerprinted files under `assets/static`. The binary embeds `assets/static` and `assets/templates` at compile time. Rebuild after a frontend change:

```bash
bun install --frozen-lockfile --cwd scripts
bun install --frozen-lockfile --cwd frontend
bun run --cwd scripts build
```

An optional browser smoke against a running instance:

```bash
PLAYWRIGHT_PATH=/path/to/playwright/index.mjs \
  BASE_URL=http://127.0.0.1:8991 SMOKE_USER=alice SMOKE_UPLOAD=1 \
  bun scripts/ui-smoke.mjs
```

## License

MIT. See [`LICENSE`](LICENSE).
