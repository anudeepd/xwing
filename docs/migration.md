# Migrating from Python X-wing

The Rust core is designed for a side-by-side cutover, not a data export.

## What carries over

- The served root and all existing files.
- `users.yaml` in compact or verbose form.
- `.xwing-trash/.index.json` and `.xwing-trash` item names.
- `.xwing-uploads` version 2 manifests and `.<name>.upload-part-<id>` staging
  files, where the session id algorithm matches.
- Audit SQLite schema.
- The current frontend build, which is embedded in the binary.

## Cutover

1. Build the binary:

   ```bash
   cargo build --release
   ```

2. Run it on a spare port against a copy or read-only view of the data:

   ```bash
   ./target/release/xwing serve \
     --root /srv/xwing \
     --users-config /etc/xwing/users.yaml \
     --admin-user alice \
     --trusted-auth-proxy 127.0.0.1/32 \
     --host 127.0.0.1 --port 9089 --no-open
   ```

3. Exercise the real frontend and a WebDAV client. The listing, editor, upload,
   delete/restore, admin, and ZIP paths are the ones covered by the live tests.

4. Point the reverse proxy's `backend_url` at the Rust listener. Keep the
   Python process stopped so only one writer owns the root.

5. Keep the Python virtualenv and binary available for rollback. The Rust server
   writes the same trash/upload layouts, so rolling back does not strand data.

## LDAPGate

Python X-wing embeds LDAPGate as ASGI middleware. The Rust binary does not.
Switch to LDAPGate's standalone reverse-proxy mode:

```yaml
proxy:
  backend_url: http://127.0.0.1:8989
  user_header: X-Forwarded-User
  secure_cookies: true
```

Then start the Rust server with:

```bash
--trusted-auth-proxy 127.0.0.1/32
```

This is the same header contract the Python integration uses. Browsers get the
LDAPGate login form; WebDAV clients get the Basic challenge; xwing-rs receives
only the authenticated username.

The admin user API no longer edits LDAPGate's `ldap.allowed_users`. Manage that
list in LDAPGate directly, or keep the Python admin for that specific action
during a transition.

## Rollback

1. Stop the Rust process.
2. Point the proxy back to the Python process.
3. Start Python X-wing with the same `--root`, `--users-config`, and LDAPGate
   settings.

Because both implementations use atomic renames and the same trash/upload
metadata, no conversion step is required for the normal case. Complete upload
manifests written by Rust are readable by Python; in-flight sessions are
node-local and should be allowed to finish or expire before a switch.

## Not migrated automatically

- In-flight upload sessions owned by a different process. Let them finish, or
  let the TTL sweep remove the staged bytes.
- Admin LDAP allowlist edits.
- Any deployment-specific `--reload` development workflow. Use a process
  supervisor instead.

## Validation checklist

- Folder JSON bootstrap has `version: 1` and the expected paths.
- A >64 KiB download matches byte-for-byte and supports `Range`.
- A browser drag-and-drop upload completes and appears without a refresh.
- A delete appears in Admin → Trash and restores from the Python-era index.
- A WebDAV client can PROPFIND, PUT, COPY, MOVE, and LOCK.
- `xwing audit --audit-db <path>` prints existing rows.
- A `users.yaml` edit changes permissions within a second without restart.
