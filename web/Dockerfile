# The built web client (web/dist from web/build.sh).
# Default stage is a runnable non-root HTTP server on port 8080; `--target files` holds only the static files.

FROM scratch AS files
COPY dist/ /

# Pin the protocol v2 relay independently of releases of the web client.
FROM rust:1-alpine AS relay
RUN apk add --no-cache musl-dev
WORKDIR /src
ADD --checksum=sha256:e5f6d1e67ff2ad560b4514d129b9e550112751c4e70058081bcc1d243a8c652c \
    https://codeload.github.com/norifm/nori-sync/tar.gz/dc649712319214458d8cfd5c7ef60c3f4c191719 /tmp/relay.tar.gz
RUN tar -xzf /tmp/relay.tar.gz --strip-components=1 \
    && cargo build --locked --release -j4 -p nori-sync-server

FROM caddy:2-alpine
RUN apk add --no-cache bash \
    && adduser -D -u 1000 -H -s /sbin/nologin nori \
    && mkdir -p /srv/nori-web /var/lib/nori-sync \
    && chown 1000:1000 /var/lib/nori-sync
COPY --from=relay /src/target/release/nori-sync-server /usr/local/bin/
COPY --from=relay /src/LICENSE /usr/local/share/nori-sync/LICENSE
COPY --from=files / /srv/nori-web/
COPY docker/entrypoint.sh /usr/local/bin/nori-entrypoint.sh
RUN chmod 555 /usr/local/bin/nori-entrypoint.sh

ENV PORT=8080 \
    XDG_CONFIG_HOME=/tmp/caddy-config \
    XDG_DATA_HOME=/tmp/caddy-data

EXPOSE 8080
USER 1000:1000

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD wget -q -O /dev/null "http://127.0.0.1:${PORT}/healthz" || exit 1

ENTRYPOINT ["/usr/local/bin/nori-entrypoint.sh"]
