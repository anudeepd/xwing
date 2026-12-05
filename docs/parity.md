# Parity with Python X-wing

The reference is `xwing` 0.4.5 on `origin/main`. Status values:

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
| Admin users API | Partial | Reads/writes YAML and applies live; no `ldap.allowed_users` sync |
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
| Generic audit request bodies | Yes | Bounded JSON/text capture, 16 KiB cap, password/token redaction |
| Embedded LDAP authentication | Yes | `--ldap-config`: login, logout, sessions, Basic auth, allowlist/group checks, rate limiting, idle timeout, header stripping |
| LDAP user/session sync | Partial | Logout and per-user revocation exist in the crate; the admin console does not rewrite `ldap.allowed_users` |
| LDAP referrals | No | `follow_referrals: true` is rejected; use a complete directory view |
| TLS | External | Terminate at the proxy |
| HTTP/2 | External | Backend is HTTP/1.1; proxy can speak h2 to clients |
| `--reload` | Partial | Accepted but a no-op; `users.yaml` still hot-reloads |
| Python test suite | Partial | 14 live HTTP, 7 CLI, and unit tests for both crates cover the core; the 328 Python tests are not ported 1:1 |
| Multi-process writes | No | One writer per storage root for uploads/trash |

## What "same" means for the frontend

The Rust server serves the exact current `assets/static` build and renders
`index.html`, `editor.html`, `admin.html`, and `error.html` from the same source
templates with the same bootstrap keys. Playwright checks loaded the listing,
subfolder, editor, and admin overview; with `SMOKE_UPLOAD=1`, the committed
smoke script uploads through the browser file input and compares the downloaded
bytes. No console or page errors were seen.

## What would make parity stronger

1. Populate the error page's per-node filesystem permission report.
2. Capture bounded JSON/text request bodies in generic audit.
3. Implement `ldap.allowed_users` synchronization if the admin console is
   expected to manage the LDAP allowlist.
4. Port the remaining Python edge-case tests to HTTP-level Rust tests.
5. Add `openat2(RESOLVE_BENEATH)` on Linux for race-free confinement.
6. Add a shared upload-session and trash store before multi-writer scaling.
