# Testing

## What 100% means here

The target is **100% of supported behavior**, not a line-coverage number.

Every public route and method below has a live test. Every upload, trash, auth,
and sendfile state transition has a unit or live test. A line percentage cannot
prove that a route exists, that a failure is safe, or that a 512 MiB download
matches its source. The behavior matrix is the stronger gate.

Current suite:

- 72 unit tests
- 5 CLI process tests
- 13 live HTTP tests
- 1 browser smoke with optional upload

All tests pass on macOS and in the Linux VM.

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
| LDAP config without a proxy fails closed | `ldap_config_without_a_trusted_proxy_fails_closed` |
| Permission denial technical report, read/write/mkdir/delete | `permission_denial_includes_filesystem_context`, `write_paths_report_permission_context` |
| Audit text and JSON bodies, secret redaction | `bulk_admin_and_trash_restart` |
| Admin page, users, metrics, activity, trash, diagnostics | `bulk_admin_and_trash_restart`, `protocol_matrix` |
| Static assets, favicon, health, readiness, metrics | `protocol_matrix` |
| Path traversal, `.env`, OS metadata, hidden internals | `security_boundaries_and_require_auth`, `paths` tests |
| CLI help, version, audit read, audit purge, flags, invalid config | `tests/cli.rs` |
| Browser listing, editor, admin, upload | `scripts/ui-smoke.mjs` |

## Coverage

Run:

```bash
MIN_LINES=80 ./scripts/coverage.sh
```

Measured on the current tree:

| Metric | Coverage |
| --- | ---: |
| Lines | 83.7% |
| Regions | 82.9% |
| Functions | 76.8% |

The CI matrix enforces an 80% line floor. The remaining lines are concentrated
in error-only branches: OS errno mapping, permission fallbacks, cleanup paths,
CLI process plumbing, and defensive sendfile state errors. They are not
untested features. They are untriggered failure modes.

A literal 100% line gate would require broad fault injection for syscall
failures and would still vary by operating system. I did not fake that number
with exclusions.

## Commands

```bash
cargo fmt --check
cargo clippy --all-targets
cargo test --release
./benchmark/verify.sh
PLAYWRIGHT_PATH=/path/to/playwright/index.mjs \
  BASE_URL=http://127.0.0.1:8991 SMOKE_USER=alice SMOKE_UPLOAD=1 \
  node scripts/ui-smoke.mjs
```

The Linux VM run uses the same commands with the source tree copied to
`/tmp/xwing-rust`.
