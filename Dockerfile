# Build
FROM rust:1.99-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock /src/
COPY src /src/src
COPY assets /src/assets
RUN cargo build --release --locked --features ldap

# Runtime
FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --create-home --home-dir /srv/xwing xwing \
    && mkdir -p /data /etc/xwing \
    && chown -R xwing:xwing /srv/xwing
COPY --from=builder /src/target/release/xwing /usr/local/bin/xwing
USER xwing
EXPOSE 8989
VOLUME ["/data"]
ENTRYPOINT ["xwing", "serve", "--root", "/data", "--host", "0.0.0.0", "--port", "8989", "--no-open"]
