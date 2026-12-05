# Architecture

## Shape

```
browser / WebDAV / admin
        |
        v
  reverse proxy (TLS, HTTP/2)
        |
        v  HTTP/1.1
  +------------------- xwing process -------------------+
  | accept loop (server.rs)                              |
  |   one SendfileStream per connection                  |
  |   one SendfileSlot per connection                    |
  |                                                      |
  |   Axum router                                        |
  |     middleware: embedded LDAP auth (optional)        |
  |     middleware: identity, CSP/cache, audit, metrics  |
  |     routes: browser, upload, WebDAV, bulk, admin     |
  |                                                      |
  |   state (state.rs)                                   |
  |     Settings + PermissionManager + AuthState         |
  |     UploadStore + TrashStore + AuditStore            |
  |     metrics, templates, storage cache                |
  +------------------------------------------------------+
        |
        v
  served root on the local filesystem
```

The binary embeds the current frontend build and Jinja-derived templates. There
is no runtime static path to deploy and no CDN dependency.

## Request lifecycle

1. `server.rs` accepts a connection, sets `TCP_NODELAY`, and wraps the socket in
   `SendfileStream`. A 16,384-connection semaphore bounds in-flight sockets.
2. The per-connection service inserts `ConnectInfo`, a `SendfileSlot`, and the
   request into the Axum router.
3. When `--ldap-config` is active, the outer `ldapgate` middleware handles
   `/_auth/login` and `/_auth/logout`, validates the signed session or Basic
   credentials, strips client identity headers, and inserts an `AuthUser`
   extension. TLS and the optional reverse proxy are still outside the process.
4. `middleware::context` resolves the identity from the `AuthUser` extension,
   or from the direct peer and trusted proxy list in header mode, computes the
   permission set, generates a CSP nonce when the query contains `edit`, and
   inserts `RequestMeta`.
5. The catch-all resolves the URL path to a path under the root, rejects
   traversal, internal files, `.env`, and OS metadata, then dispatches by method.
6. The response passes back through the security/cache middleware, generic audit,
   and the optional gzip layer.
7. For a file response at or above 64 KiB, the handler arms the `SendfileSlot`
   with the file descriptor and range. Hyper writes the response head; the
   connection wrapper sees `\r\n\r\n`, then turns the placeholder body bytes into
   `sendfile(2)` calls. Content length and framing are unchanged.

## Core types

- `Settings`: immutable process configuration plus pre-resolved internal paths
  and the parsed embedded LDAP config.
- `AuthState`: signed sessions, LDAP directory pool, Basic-auth cache, login and
  logout routes, and rate limiting. Lives in the `ldapgate` crate and can be
  mounted by any Axum application.
- `PermissionManager`: a `users.yaml` table behind an `RwLock`, checked against
  the file mtime at most once per second. Invalid reloads keep the last good
  table.
- `ResolvedPath`: canonical filesystem path plus root-relative display path.
- `Bootstrap`: typed folder payload serialized once for JSON or the HTML shell.
- `UploadStore` / `UploadSession`: session table, manifest path, staged file,
  committed ranges, and a per-session write lock.
- `TrashStore` / `Transaction`: recoverable moves plus a persisted index.
- `AuditStore`: bounded channel to one SQLite writer; reads open short-lived
  connections.
- `SendfileSlot`: per-connection handoff from handler to transport.

## Path safety

`safe` resolution is deliberately explicit:

- Reject NUL bytes and any `..` component.
- Resolve the parent chain to a canonical path and require it under the root.
- Follow the final symlink for reads, writes, MKCOL, and PROPFIND.
- Keep the final symlink itself for DELETE, MOVE, and COPY, so those operations
  act on the link rather than its target.
- Hide `.xwing-trash`, `.xwing-uploads`, the configured temp directory, and the
  users/LDAP/audit files (including SQLite `-wal`, `-shm`, `-journal` siblings).
- Reject any path containing a `.env` component.
- Treat `.DS_Store`, `Thumbs.db`, `._*`, `__MACOSX`, and similar entries as
  ignored system files.

The canonicalize-based check is race-free against URL traversal but not against
a local attacker who can replace directories with symlinks while a request is
in flight. Remote users cannot create symlinks through the API. A future Linux
hardening step would use `openat2(RESOLVE_BENEATH)`.

## Upload state machine

```
init -> open --chunk--> ranges accumulate --complete--> publish (rename)
  |        |                                            |
  |        +--cancel / TTL sweep-----------------------> remove staged
  +--existing key returns the same session
```

- Session id is derived from user, upload key, filename, size, directory, and
  fingerprint; a retried init returns the existing session.
- Every chunk carries offset, length, and SHA-256.
- Non-overlapping windows stream directly into the staged file. A bad digest is
  not credited, so `complete` cannot publish it.
- A window that overlaps already-committed ranges is first written to a temp
  file, its digest is checked, the overlapping bytes are compared with staging,
  and only then is the full range copied in. A conflicting retry gets 409
  `RANGE_CONFLICT`.
- `complete` verifies the staged length, fsyncs, preserves an existing file mode
  or applies the process umask-derived mode, renames into place, and fsyncs the
  directory.
- Manifests live in `.xwing-uploads`; staged files live beside their destination
  as `.<name>.upload-part-<id>`, so publish is a same-filesystem rename.
- Expired sessions are swept every five minutes and on startup.
- Shutdown drains active connections for up to 60 seconds; upload staging is
  durable and resumes after restart.

## Delete and trash

A single delete or a bulk delete moves the selected top-level paths into
`.xwing-trash` under timestamped names and records a transaction. The index is
written atomically and fsynced. A failure during the move rolls back prior
moves; a failure writing the index rolls back the whole transaction.

Restore pops the transaction first, so a double-click cannot restore the same
items twice. Name conflicts become `(restored)` then `(restored-N)`. The index
loader resolves the nearest existing ancestor, so restoring a child into a
folder that no longer exists still recreates the parent safely.

## Audit

Writes go through a bounded channel to one background writer that batches up to
128 rows per transaction. This keeps file operations off the SQLite hot path.
Reads are short-lived connections against the same WAL database. The schema is
identical to Python X-wing, so `xwing audit` and the admin views work against an
existing database.

## Limits

| Limit | Default | Source |
| --- | ---: | --- |
| Upload size | 10 GiB | `--max-upload-gb` |
| Upload window | 16 MiB | `--max-chunk-mb` |
| Advertised windows per file | 2 | `--upload-concurrency` |
| Session TTL | 60 min | `--session-ttl-minutes` |
| Open sessions per user | 16 | fixed |
| Open sessions per node | 512 | fixed |
| ZIP entries | 10,000 | `--max-chunks` |
| ZIP uncompressed size | upload limit | derived |
| Concurrent ZIP builds | 1 | semaphore |
| Connections | 16,384 | fixed |
| JSON admin bodies | 64 KiB | handler |
| Bulk bodies | 1 MiB | handler |
| Diagnostic reports | 16 KiB | handler |

## Deliberate non-goals in this branch

- TLS termination
- HTTP/2 on the backend
- Multi-node shared upload/trash state
- Object-store (S3) upload sessions
- Replacing the built frontend
