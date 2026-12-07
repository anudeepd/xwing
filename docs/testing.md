# Testing

## What 100% means here

The target is **100% of supported behavior**, not a line-coverage number.

Every public route and method below has a live test. Every upload, trash, auth,
and sendfile state transition has a unit or live test. A line percentage cannot
prove that a route exists, that a failure is safe, or that a 512 MiB download
matches its source. The behavior matrix is the stronger gate.

Current suite: 438 Rust tests with `--features ldap` (397 without LDAP).

- 385 server unit tests
- 15 server binary tests
- 20 CLI process tests
- 18 live HTTP tests
- 1 browser smoke with optional upload
- 1 login-template browser smoke (password reveal, error focus)
- 1 full-stack LDAP browser E2E (login, admin allowlist sync, logout)

The shared `ldapgate` crate runs its own 158 tests in its repository.

All tests pass on macOS in the current run. Run the same commands in the Linux VM before release.

## Route and behavior matrix

| Surface | Test |
| --- | --- |
| Folder HTML, folder JSON, HEAD, OPTIONS | `browser_download_and_ranges`, `protocol_matrix` |
| Downloads, ranges, ETags, conditional requests, zero-byte files | `browser_download_and_ranges`, `protocol_matrix` |
| Editor, CRLF-preserving bootstrap, PUT save | `write_editor_delete_restore` |
| Put, delete, undo, mkdir, rename semantics | `write_editor_delete_restore`, `protocol_matrix` |
| WebDAV PROPFIND depths, MKCOL, COPY, MOVE, LOCK, UNLOCK | `webdav_methods`, `protocol_matrix` |
| Copy overwrite, move overwrite, displaced trash | `zip_copy_overwrite_and_diagnostics` |
| Symlink inside root, escaping symlink read/delete | `zip_copy_overwrite_and_diagnostics` |
| Folder ZIP, selected ZIP, entry/byte limits | `zip_copy_overwrite_and_diagnostics`, `zip_util` tests |
| Bulk delete, max 500 paths, restore one, restore many, purge | `bulk_admin_and_trash_restart`, `protocol_matrix` |
| Trash index restart, pending-transaction rollback, Python index shape | `bulk_admin_and_trash_restart`, `trash` tests |
| Resumable init, status, binary chunk, multipart chunk, complete, cancel | `resumable_upload_binary_and_multipart`, `protocol_matrix` |
| Digest mismatch, bad offset, empty chunk, length mismatch, owner mismatch | `protocol_matrix` |
| Oversized chunk cannot overwrite a credited range | `resumable_upload_binary_and_multipart` |
| Upload restart, sweep, corrupt manifest, publish mode | `upload` tests |
| Permissions reload, trusted and untrusted proxy identity | `permissions_reload_and_readiness`, `auth` tests |
| Embedded LDAP browser login, logout, signed cookie, header stripping, idle timeout | `embedded_ldap_login_basic_webdav_admin_and_idle_timeout`, the ldapgate crate's `tests/embedded.rs` |
| Embedded LDAP WebDAV Basic auth, challenge, successful-auth cache | `embedded_ldap_login_basic_webdav_admin_and_idle_timeout`, `basic_auth_challenges_accepts_caches_and_strips_headers` |
| LDAP allowlist, group membership, ambiguous search, outage, bounded pool | the ldapgate crate's `tests/ldap_directory.rs` |
| Login CSRF one-time use, Origin/Referer check, rate lockout, secure-cookie HTTPS gate | the ldapgate crate's `tests/embedded.rs`, `embedded_ldap_secure_cookies_require_forwarded_https` |
| Invalid LDAP config fails startup; valid config runs without a trusted proxy | `invalid_ldap_config_fails_startup`, `ldap_config_runs_in_process_without_a_trusted_proxy` |
| Permission denial technical report, read/write/mkdir/delete | `permission_denial_includes_filesystem_context`, `write_paths_report_permission_context` |
| Audit text and JSON bodies, secret redaction | `bulk_admin_and_trash_restart` |
| Admin page, users, metrics, activity, trash, diagnostics | `bulk_admin_and_trash_restart`, `protocol_matrix` |
| Static assets, favicon, health, readiness, metrics | `protocol_matrix` |
| Path traversal, `.env`, OS metadata, hidden internals | `security_boundaries_and_require_auth`, `paths` tests |
| CLI help, version, audit read, audit purge, flags, invalid config | `tests/cli.rs` |
| Browser listing, editor, admin, upload | `scripts/ui-smoke.mjs` |
| Login template password reveal, error focus, visibility | `scripts/ui-login-smoke.mjs` |
| Full-stack login, admin allowlist add/remove, live login policy, logout | `scripts/ui-auth-e2e.mjs` |

## Platform coverage

Linux and macOS run the full suite. Windows runs the portable suite plus the
wheel smoke tests in both auth modes. Tests that assert Unix errno codes, POSIX
mode bits, root-relative paths, signals, or the `sendfile` transport are
`#[cfg(unix)]`; the Windows code paths use buffered responses, operating-system ACL
enforcement, Ctrl+C shutdown, and positional `seek_read`/`seek_write`.

## Coverage

Run:

```bash
./scripts/coverage.sh
MIN_LINES=100 MIN_BRANCHES=100 ./scripts/coverage.sh
```

Measured on the current tree:

| Metric | Coverage |
| --- | ---: |
| Lines | 100.00% (16,619 / 16,619) |
| Branches | 100.00% (1,426 / 1,426) |

The gate is `scripts/coverage-union.mjs`. It unions counters by source location.
`cargo-llvm-cov`'s own summary counts the same source region once per test
binary that links it, so a branch exercised by one binary can still be reported
as missing by another binary's copy. The raw LLVM summary for the same run is
99.98% lines and 99.78% branches on the default build; the difference is
exactly those duplicate regions, not uncovered source. Both numbers are
printed on every run.

There are no `#[coverage(off)]` attributes, no ignored tests, and no coverage
exclusions. Failure paths that the operating system cannot produce portably
(short writes, fsync failures, sendfile errors, lock failures, deleted working
directories) use deterministic `#[cfg(test)]` fault seams, and the tests assert
the real error response or rollback behavior.

## Commands

```bash
cargo fmt --check
cargo clippy --workspace --all-targets
cargo test --workspace --release --features ldap
./benchmark/verify.sh
PLAYWRIGHT_PATH=/path/to/playwright/index.mjs \
  BASE_URL=http://127.0.0.1:8991 SMOKE_USER=alice SMOKE_UPLOAD=1 \
  node scripts/ui-smoke.mjs
PLAYWRIGHT_PATH=/path/to/playwright/index.mjs \
  node scripts/ui-login-smoke.mjs
PLAYWRIGHT_PATH=/path/to/playwright/index.mjs \
  node scripts/ui-auth-e2e.mjs
```

The Linux VM run uses the same commands with the source tree copied to
`/tmp/xwing-rust`.
