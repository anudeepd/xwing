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
   cargo build --release --features ldap
   ```

2. Run it on a spare port against a copy or read-only view of the data:

   ```bash
   ./target/release/xwing serve \
     --root /srv/xwing \
     --users-config /etc/xwing/users.yaml \
     --admin-user alice \
     --ldap-config /etc/xwing/ldapgate.yaml \
     --host 127.0.0.1 --port 9089 --no-open
   ```

3. Exercise the real frontend and a WebDAV client. The listing, editor, upload,
   delete/restore, admin, and ZIP paths are the ones covered by the live tests.

4. Point the reverse proxy's `backend_url` at the Rust listener. Keep the
   Python process stopped so only one writer owns the root.

5. Keep the Python virtualenv and binary available for rollback. The Rust server
   writes the same trash/upload layouts, so rolling back does not strand data.

## LDAPGate

Python X-wing embeds LDAPGate as ASGI middleware. The Rust binary embeds the
same behavior natively through the `ldapgate` crate. Reuse the existing
LDAPGate YAML and start the Rust server with `--ldap-config`:

```yaml
ldap:
  url: ldaps://dc.example.com:636
  bind_dn: CN=svc-xwing,CN=Users,DC=example,DC=com
  bind_password: "replace-with-the-service-password"
  base_dn: DC=example,DC=com
  user_filter: "(sAMAccountName={username})"
  group_dn: CN=xwing-users,CN=Users,DC=example,DC=com
proxy:
  # Generate with: openssl rand -base64 48
  secret_key: "u7Qm2xK9pR4sT8vW6yC3nH5jF1dL0aZb"
  secure_cookies: true
  trusted_proxies: ["127.0.0.1/32"]
```

```bash
xwing serve --root /srv/xwing --users-config /etc/xwing/users.yaml \
  --ldap-config /etc/xwing/ldapgate.yaml \
  --admin-user alice --no-open
```

There is no separate LDAPGate process and no `--trusted-auth-proxy` requirement
for the LDAP path. Browsers get the login form and signed session cookie;
WebDAV clients get the Basic challenge. The embedded middleware strips
client-supplied identity headers and `Authorization` before forwarding the
authenticated username.

Unsupported or changed settings:

- `proxy.backend_url`, `listen_host`, `listen_port`, `max_body_size`, and
  `max_response_size` are accepted but ignored; X-wing is not proxying bytes.
- `follow_referrals` is supported. Set `referral_allowed_hosts` unless you
  explicitly disable `block_unrestricted_referrals`.
- `secure_cookies: true` requires `X-Forwarded-Proto: https` from a trusted
  proxy. Set it false only for plain HTTP development.
- The admin user API rewrites `ldap.allowed_users` from the admin user list and
  applies it live. Set `manage_ldap_allowlist: false` for group-only behavior.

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
- Admin LDAP allowlist edits synchronize `ldap.allowed_users` unless
  `manage_ldap_allowlist: false` is configured; directory connection, filter,
  and group settings remain managed in `ldapgate.yaml`.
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
