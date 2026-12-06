# Operations

## Recommended deployment

```
client -> TLS / HTTP/2 reverse proxy -> xwing-rs :8989 -> local storage
```

- Terminate TLS and HTTP/2 at nginx, Envoy, or another proxy.
- Run one xwing process per storage root, on loopback or a private interface.
- Choose one identity source:
  - **Embedded LDAP** with `--ldap-config`: X-wing handles the login form,
    sessions, WebDAV Basic auth, group checks, and idle timeout in-process.
  - **Trusted header** with `--trusted-auth-proxy`: another proxy authenticates
    the user and supplies the configured user header.
- Keep the backend listener private. It speaks HTTP/1.1 without TLS.

## Embedded LDAP

Build X-wing with `--features ldap` to include this path. `--ldap-config` reads
the LDAPGate YAML shape. No LDAPGate process, reverse proxy hop, or body-size cap
is involved.

```yaml
ldap:
  url: ldaps://dc.example.com:636
  bind_dn: CN=svc-xwing,CN=Users,DC=example,DC=com
  bind_password: "replace-with-the-service-password"
  base_dn: DC=example,DC=com
  user_filter: "(sAMAccountName={username})"
  group_dn: CN=xwing-users,CN=Users,DC=example,DC=com
  timeout: 10
  tls_validate: REQUIRED
  pool_size: 4
  follow_referrals: false
  # referral_allowed_hosts: ["dc2.example.com"]

proxy:
  # Generate with: openssl rand -base64 48
  secret_key: "u7Qm2xK9pR4sT8vW6yC3nH5jF1dL0aZb"
  session_ttl: 3600
  idle_timeout: 900
  secure_cookies: true
  trusted_proxies: ["127.0.0.1/32"]
  # Optional shared state for multiple xwing processes.
  revocation_path: /var/lib/xwing/revoked.json
  rate_limit_state_path: /var/lib/xwing/rate.json
  # The admin user list becomes ldap.allowed_users. Set false for group-only.
  manage_ldap_allowlist: true
```

A fill-in file is in
[`deploy/ldapgate.yaml.example`](../deploy/ldapgate.yaml.example).

```bash
xwing serve \
  --root /data \
  --users-config /etc/xwing/users.yaml \
  --admin-user alice \
  --ldap-config /etc/xwing/ldapgate.yaml \
  --host 127.0.0.1 --port 8989 --no-open
```

The embedded middleware:

- Redirects browser requests to `/_auth/login` and serves the login form.
- Accepts `Authorization: Basic` for WebDAV and API clients, with a short
  successful-auth cache.
- Issues an HMAC-signed, HttpOnly session cookie. Logout revokes the session.
- Applies `ldap.allowed_users` and `ldap.group_dn`, with a 500 ms floor on the
  authentication path to reduce timing differences.
- Enforces `proxy.idle_timeout` on each request without a server-side session
  table.
- Strips client-supplied user headers, `Authorization`, and `X-Forwarded-*`
  before setting the authenticated identity.
- Adds a per-IP and per-username login/Basic failure lockout.
- Can follow LDAP referrals. Set `follow_referrals: true` and list the allowed
  referral hosts. Referrals to other hosts, unsafe schemes, or URLs with
  credentials are rejected.
- Shares logout revocation and rate-limit state through small JSON files when
  `revocation_path` and `rate_limit_state_path` are set. File writes use a lock,
  mode `0600`, and atomic rename.
- Rewrites `ldap.allowed_users` from the admin user list unless
  `manage_ldap_allowlist` is false. The write is validated, applied live, and
  rolled back on error.

Set `secure_cookies: false` only for plain-HTTP development. When it is true,
every request must arrive with `X-Forwarded-Proto: https` from a peer in
`proxy.trusted_proxies`; otherwise X-wing returns `421 HTTPS required`. This
includes health checks and static files. Probe through the TLS proxy, or use a
trusted proxy that sets the forwarded scheme header.

`--auth-idle-timeout` overrides `proxy.idle_timeout` for both the embedded
session and the browser inactivity timer. The value must not exceed
`proxy.session_ttl`. `XWING_LDAP_CONFIG` is the environment fallback for
`--ldap-config`.

Plain `ldap://` without STARTTLS and `tls_validate: NONE` are refused by
default; disable `block_plaintext_ldap` or `block_tls_verify_none` only for a
local test. LDAP config changes require a restart; `users.yaml` permissions and
admin allowlist changes still hot-reload. The admin user API writes both files
atomically and revokes the removed user's sessions.

### Reverse proxy sketch

```nginx
server {
  listen 443 ssl;
  http2 on;
  client_max_body_size 32m;   # at least --max-chunk-mb plus multipart overhead

  location / {
    proxy_pass http://127.0.0.1:8989;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    # Do not set X-Forwarded-User when X-wing runs embedded LDAP auth.
    proxy_request_buffering off;
    proxy_buffering off;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
  }
}
```

Set `client_max_body_size` and any proxy body cap at or above the upload window.
`proxy_request_buffering off` matters for large uploads and streamed downloads.

## Trusted header mode

If another proxy already authenticates the user, pass its address and the header
it sets:

```bash
xwing serve \
  --root /data \
  --users-config /etc/xwing/users.yaml \
  --admin-user alice \
  --trusted-auth-proxy 127.0.0.1/32 \
  --user-header X-Forwarded-User \
  --host 127.0.0.1 --port 8989 --no-open
```

A header is honoured only when the direct peer is in the trusted list. An
untrusted header is ignored, or rejected when `--require-auth` is set. Do not
combine this mode with `--ldap-config`; the embedded identity always wins.

## Systemd

A hardened unit is in [`deploy/xwing.service`](../deploy/xwing.service). It
assumes:

- binary at `/usr/local/bin/xwing`
- data at `/srv/xwing`
- config at `/etc/xwing/users.yaml`
- a dedicated `xwing` user

Add `--ldap-config /etc/xwing/ldapgate.yaml` to `ExecStart` when using embedded
LDAP. Then:

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now xwing
```

## Health and metrics

- `GET /_xwing/healthz` always answers if the process is alive.
- `GET /_xwing/readyz` checks that the served root is a readable directory.
- `GET /_xwing/metrics` is Prometheus text.

Both health endpoints bypass authentication so a load balancer can probe before
auth. When `secure_cookies` is true, they still require HTTPS or a trusted
`X-Forwarded-Proto: https` header. Without LDAP, the metrics endpoint is
unauthenticated; bind the listener to a private network or block the path at the
proxy if metrics must stay internal. With `--ldap-config`, metrics require a
session or Basic credentials.

## Capacity

Measured on loopback, not a network:

- 65k small GET/s on a 12-core host, 100 connections
- about 27 GiB/s large-file transfer, 2 connections (range overlaps copyparty)
- 16 MiB RSS after a small-file run
- 59 ms cold start

A million concurrent users is not one process. A practical starting point:

1. Put a CDN in front of immutable downloads and static bundles. Downloads are
   range-capable and cacheable.
2. Put a layer-7 load balancer in front of several xwing origin nodes. Balance
   by connection or request hash. Reads do not need affinity.
3. For writes, pin each storage root to one writer node, or introduce a shared
   upload-session/trash store. This branch keeps both in process memory and local
   files.
4. Size file descriptors, ephemeral ports, and proxy connection pools for the
   expected concurrent connections. The process caps itself at 16,384
   connections; raise `MAX_CONNECTIONS` in `src/server.rs` after tuning the OS.
5. Separate audit/admin traffic from the data plane if audit volume is high. The
   audit writer is single-threaded by design.

Rough capacity math for a read replica: at 64k small requests/s per 12-core
host, 10 nodes handle 640k small requests/s. Large-file capacity is bounded by
the NIC, not the request path; a 25 GbE link tops out near 3 GiB/s regardless of
the loopback number. Measure on the real network.

## Backups and recovery

- Back up the served root. Uploads publish with a same-filesystem rename, so a
  backup sees either the old file or the complete new file.
- Back up `.xwing-trash` if undo/restore matters. Its `.index.json` is the
  recovery metadata.
- Back up the audit SQLite database with SQLite's online backup API or after
  stopping the process. WAL and SHM siblings are part of the database.
- Graceful shutdown stops accepting, drains active connections for up to 60
  seconds, then closes sessions. A download slower than that is truncated;
  systemd's stop timeout is set to 70 seconds to leave room.
- Upload sessions survive a restart through `.xwing-uploads` manifests. The TTL
  sweep removes expired sessions on startup and every five minutes.
- A crash can leave a hidden `.<name>.upload-part-<id>` staging file. It is
  never served; the listing reaper removes untouched files after the longer of
  six hours and twice the session TTL.

## Log rotation

`--log-file` uses a non-rotating appender. Either rotate it with `logrotate` and
send `SIGHUP`-free restarts, or log to stdout/journald and let journald rotate.

## Security checklist

- Bind the backend to loopback or a private interface.
- With embedded LDAP, keep `proxy.secret_key` random and at least 32 characters,
  and keep the LDAP bind password out of world-readable files.
- With trusted headers, always pass `--trusted-auth-proxy`; without it, an
  `X-Forwarded-User` header is ignored and requests are anonymous.
- Use `--require-auth` when the proxy must be the only entry point.
- Keep `users.yaml` mode `0600`; it is created/updated with private permissions.
- Do not grant write/delete to `"*"` on an internet-facing instance.
- Keep `--admin-user` limited to named operators.
- Run as a dedicated unprivileged user with only the data root writable.
- Keep the proxy body cap and `--max-chunk-mb` aligned.
- Put TLS in front; the backend has no TLS and no HTTP/2.
- Monitor 413/403/5xx rates and disk free space.
- Audit bodies are capped at 32 KiB of input and 16 KiB of stored text. Password
  and token fields are replaced with `[redacted]` before storage.

## Troubleshooting

- **413 before the upload reaches xwing**: the proxy body cap is below the
  upload window. Raise it and `client_max_body_size`. Embedded LDAP adds no body
  cap of its own.
- **421 HTTPS required**: `secure_cookies` is true and X-wing did not see
  `X-Forwarded-Proto: https` from a trusted proxy. Fix the proxy header or the
  `trusted_proxies` list. For a work app that runs on plain HTTP, set
  `secure_cookies: false`. The cookie will not have the `Secure` flag.
- **403 on every request behind a trusted proxy**: `--trusted-auth-proxy` does
  not include the proxy's source address, or `--user-header` does not match.
- **403 after login with embedded LDAP**: the user is outside `allowed_users` or
  `group_dn`, or the sandbox test directory cannot bind the user DN.
- **A removed user can still sign in**: check `manage_ldap_allowlist`. If it is
  false, the admin console does not change `ldap.allowed_users`. Remove the user
  from the LDAP group or enable allowlist management.
- **Large download is slower than expected**: confirm the file is at least
  64 KiB, the connection is HTTP/1.1, and `sendfile` is available on the platform.
- **Admin console 403**: it requires embedded LDAP or a trusted proxy, a
  signed-in non-anonymous user, and that user in `--admin-user`.
- **Uploads resume after restart but the page reloads**: the browser keeps the
  upload key; the server manifest recovery is independent of the process.
- **Disk full**: 507 is returned for `ENOSPC`/`EDQUOT`; staging files are removed
  on failure.
