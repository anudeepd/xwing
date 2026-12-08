# Parity with Python X-wing

The reference is `xwing` 0.4.5 on the archived `python` branch. Status values:

- **Yes**: implemented and exercised by the Rust test suite or a live check.
- **Partial**: ordinary paths work; the listed edge or admin detail differs.
- **External**: handled by a proxy in front of this binary, not in-process.
- **No**: not in this branch.

| Area | Status | Notes |
| --- | --- | --- |
| Folder HTML shell | Yes | Same built bundle and bootstrap JSON shape |
| Folder JSON API | Yes | `application/vnd.xwing.directory+json`, same fields |
| File download | Yes | Streaming; range, ETag, conditional requests |
| Zero-copy large files | Yes | `sendfile(2)` on Linux/macOS/iOS/FreeBSD; live-tested on macOS and Linux; 64 KiB threshold |
| Text editor | Yes | Same CodeMirror bundle, CRLF-preserving bootstrap, 1 MiB preview |
| Drag-and-drop upload | Yes | Same resumable protocol used by the current bundle |
| Simple PUT | Yes | Atomic staging, mode preservation, size limits |
| Resumable init/chunk/status/complete/cancel | Yes | Durable manifests and restart recovery |
| Multipart chunk fallback | Yes | Fields must precede the file field, as the browser sends them |
| SHA-256 verification | Yes | Every chunk; overlap retries verified against staging |
| Upload diagnostics | Yes | Bounded reports and admin read endpoint |
| Delete/undo/trash | Yes | Python-compatible `.index.json` shape |
| Bulk delete | Partial | Max 500 paths tested; top-level dedupe is code-only |
| Folder ZIP | Yes | Limits, symlink handling, empty folders, temp streaming |
| Selection ZIP | Yes | Timestamped `xwing-selection-*.zip` name |
| WebDAV PROPFIND | Yes | Depth 0/1; infinity rejected |
| WebDAV MKCOL/COPY/MOVE | Partial | Overwrite and displaced-destination trash tested; rollback failure path is code-only |
| WebDAV LOCK/UNLOCK | Yes | Finder-compatible minimal lock response |
| `users.yaml` compact/verbose | Yes | Same defaults and validation |
| Permission hot reload | Yes | One-second mtime check; invalid edits keep last good |
| Trusted auth proxy | Yes | Direct peer IP/CIDR only, same trust rule |
| Admin page | Yes | Same bundle and bootstrap |
| Admin users API | Yes | Reads/writes YAML, rewrites `ldap.allowed_users`, applies live, and rolls back on error |
| Admin trash API | Yes | List, restore one, restore many, delete one, empty |
| Admin metrics | Yes | Storage scan cached 30 s |
| Admin activity | Yes | Same SQLite schema, filters, summaries, purge |
| Audit CLI | Yes | `xwing audit`, `xwing audit purge` |
| Gzip | Partial | HTML/JSON/text over 1 KiB; sendfile bodies and 206 skip |
| CSP and active-content sandbox | Yes | Same app CSP; uploaded HTML/SVG/JS get opaque sandbox |
| `.env` denial | Yes | Including nested and symlink targets |
| OS metadata hiding | Yes | Listing, download, PROPFIND, ZIP |
| Internal file hiding | Yes | Trash, uploads, tmp, configs, audit DB and WAL siblings |
| Path traversal / symlink escape | Yes | Canonical parent check; symlink semantics tested |
| Directory traversal race (openat2) | No | Local-attacker race remains, as documented |
| Styled error page | Yes | Same template, with node, process, mode, and access details |
| Generic audit request bodies | Yes | Bounded JSON/text capture on non-file-mutation requests (16 KiB cap, secret redaction); uploads remain metadata-only |
| Embedded LDAP authentication | Yes | `--ldap-config`: login, logout, sessions, Basic auth, allowlist/group checks, rate limiting, idle timeout, header stripping |
| LDAP admin allowlist sync | Yes | Atomic `users.yaml` plus `ldap.allowed_users` write, live apply, rollback, and session revocation |
| LDAP referrals | Yes | Host allowlist, unsafe scheme rejection, TLS check, service bind |
| Shared LDAP state | Yes | `revocation_path` and `rate_limit_state_path` |
| LDAP login template | Yes | X-wing login template, custom renderer API, safe error codes |
| LDAP login details | Partial | Login success uses 303 (correct POST/redirect/GET); directory outage returns 503 instead of invalid credentials |
| TLS | External | Terminate at the proxy |
| HTTP/2 | External | Backend is HTTP/1.1; proxy can speak h2 to clients |
| `--reload` | Partial | Accepted but a no-op; `users.yaml` still hot-reloads |
| Python test suite | Partial | 438 Rust tests with LDAP plus the ldapgate crate's 158 tests cover the core and auth flows; the 328 Python tests are not ported 1:1 |
| Multi-process writes | No | One writer per storage root for uploads/trash |

## What "same" means for the frontend

The Rust server serves the exact current `assets/static` build and renders
`index.html`, `editor.html`, `admin.html`, and `error.html` from the same source
templates with the same bootstrap keys. Playwright checks loaded the listing,
subfolder, editor, and admin overview; with `SMOKE_UPLOAD=1`, the committed
smoke script uploads through the browser file input and compares the downloaded
bytes. No console or page errors were seen.

## What would make parity stronger

1. Add a shared upload-session and trash store before multi-writer scaling.
2. Port the remaining Python edge-case tests to HTTP-level Rust tests.
3. Add `openat2(RESOLVE_BENEATH)` on Linux for race-free confinement.
4. Add continuous 100% line and branch coverage gates for both crates.
