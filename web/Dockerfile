# The built web client (web/dist from web/build.sh).
# Default stage is a runnable non-root HTTP server on port 8080; `--target files` holds only the static files.

FROM scratch AS files
COPY dist/ /

# Pin the protocol v3 relay independently of releases of the web client.
# Built by the computer's own compiler for either image: under emulation the arm64 one took far longer than
# the rest of the release. The relay is all Rust, so Rust's own linker and musl are enough.
FROM --platform=$BUILDPLATFORM rust:1-alpine AS relay
ARG TARGETARCH
# With --target below, only the relay gets this, not the macros that run during the build.
ENV RUSTFLAGS="-C linker=rust-lld"
RUN apk add --no-cache musl-dev
WORKDIR /src
ADD --checksum=sha256:50183e711b6c88001195de61970a8e0988513422bc64b8c94cde73d742fae650 \
    https://codeload.github.com/norifm/nori-sync/tar.gz/ee0c05a144719bd5497b4d8e4300238547eaa218 /tmp/relay.tar.gz
RUN tar -xzf /tmp/relay.tar.gz --strip-components=1 \
    && case "$TARGETARCH" in amd64) arch=x86_64 ;; arm64) arch=aarch64 ;; *) echo "no relay for $TARGETARCH" >&2; exit 1 ;; esac \
    && rustup target add "$arch-unknown-linux-musl" \
    && cargo build --locked --release -j4 -p nori-sync-server --target "$arch-unknown-linux-musl" \
    && mv "target/$arch-unknown-linux-musl/release/nori-sync-server" /usr/local/bin/

FROM caddy:2-alpine
RUN apk add --no-cache bash \
    && adduser -D -u 1000 -H -s /sbin/nologin nori \
    && mkdir -p /srv/nori-web /var/lib/nori-sync \
    && chown 1000:1000 /var/lib/nori-sync
COPY --from=relay /usr/local/bin/nori-sync-server /usr/local/bin/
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
