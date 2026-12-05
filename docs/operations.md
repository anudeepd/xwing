# Operations

## Recommended deployment

```
client -> TLS / HTTP/2 / LDAPGate -> xwing-rs :8989 -> local storage
```

- Terminate TLS and HTTP/2 at nginx, Envoy, or LDAPGate standalone.
- Run LDAPGate in standalone reverse-proxy mode with `backend_url` pointing at
  this binary. It injects `X-Forwarded-User` and handles login, logout, Basic
  auth for WebDAV, and cookies.
- Start xwing-rs with `--trusted-auth-proxy <proxy IP/CIDR>` and the matching
  `--user-header`.
- Keep the backend listener on loopback or a private network. It speaks
  HTTP/1.1 without TLS.

### LDAPGate example

`ldapgate.yaml`:

```yaml
proxy:
  listen_host: 0.0.0.0
  listen_port: 9000
  backend_url: http://127.0.0.1:8989
  secret_key: replace-with-a-long-random-value
  session_ttl: 3600
  idle_timeout: 900
  user_header: X-Forwarded-User
  secure_cookies: true
```

A fill-in config is in
[`deploy/ldapgate.yaml.example`](../deploy/ldapgate.yaml.example). Run
`ldapgate serve --config /etc/ldapgate.yaml` and:

```bash
xwing serve \
  --root /data \
  --users-config /etc/xwing/users.yaml \
  --admin-user alice \
  --trusted-auth-proxy 127.0.0.1/32 \
  --host 127.0.0.1 --port 8989 --no-open
```

LDAPGate strips any client-supplied user header, `Authorization`, and
`X-Forwarded-*` headers before it injects the authenticated username. That is
why the Rust trust check is direct-peer only.

Standalone mode is a data-path proxy, not middleware. It streams every upload
and download through the LDAPGate Python process. Its defaults cap request and
response bodies at 10 MiB. Set `proxy.max_body_size` to at least the upload
window plus multipart overhead, and `proxy.max_response_size` to at least the
largest file. The example config raises both. If large-file throughput matters,
measure the proxy hop before production.

`--ldap-config` is accepted only to read `proxy.idle_timeout` for the frontend
session timer. It does not embed LDAPGate; the standalone proxy is required.
Startup fails if `--ldap-config` is passed without at least one
`--trusted-auth-proxy`, so a mistaken flag cannot silently become an
unauthenticated deployment. Use `--auth-idle-timeout` when no LDAPGate YAML is
available; it overrides the value read from the file.

### nginx sketch

```nginx
server {
  listen 443 ssl;
  http2 on;
  client_max_body_size 32m;   # at least --max-chunk-mb plus multipart overhead

  location / {
    proxy_pass http://127.0.0.1:8989;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    # Set this only when nginx itself authenticated the user (for example
    # $remote_user after auth_basic or an auth_request subrequest). If LDAPGate
    # is the front proxy, nginx should target LDAPGate and must not overwrite it.
    # proxy_set_header X-Forwarded-User $remote_user;
    proxy_request_buffering off;
    proxy_buffering off;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
  }
}
```

Set `client_max_body_size` and any proxy body cap at or above the upload window.
`proxy_request_buffering off` matters for large uploads and streamed downloads.

## Systemd

A hardened unit is in [`deploy/xwing.service`](../deploy/xwing.service). It
assumes:

- binary at `/usr/local/bin/xwing`
- data at `/srv/xwing`
- config at `/etc/xwing/users.yaml`
- a dedicated `xwing` user

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now xwing
```

## Health and metrics

- `GET /_xwing/healthz` always answers if the process is alive.
- `GET /_xwing/readyz` checks that the served root is a readable directory.
- `GET /_xwing/metrics` is Prometheus text.

Both health endpoints are public so a load balancer can probe before auth. The
metrics endpoint is not authenticated; bind the listener to a private network or
block the path at the proxy if metrics must stay internal.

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
- Always pass `--trusted-auth-proxy`; without it, an `X-Forwarded-User` header is
  ignored and requests are anonymous.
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
  upload window. Raise it and `client_max_body_size`.
- **403 on every request behind LDAPGate**: `--trusted-auth-proxy` does not
  include the proxy's source address, or `--user-header` does not match.
- **Large download is slower than expected**: confirm the file is at least
  64 KiB, the connection is HTTP/1.1, and `sendfile` is available on the platform.
- **Admin console 403**: it requires LDAPGate or a trusted proxy, a signed-in
  non-anonymous user, and that user in `--admin-user`.
- **Uploads resume after restart but the page reloads**: the browser keeps the
  upload key; the server manifest recovery is independent of the process.
- **Disk full**: 507 is returned for `ENOSPC`/`EDQUOT`; staging files are removed
  on failure.
