# The built web client (web/dist from web/build.sh).
# Default stage is a runnable non-root HTTP server on port 8080; `--target files` holds only the static files.

FROM scratch AS files
COPY dist/ /

# Pin the protocol v3 relay independently of releases of the web client.
# Built by the computer's own compiler for either image: under emulation the arm64 one took far longer than
# the rest of the release. Clang builds the TLS library for the target without a cross sysroot.
FROM --platform=$BUILDPLATFORM rust:1-alpine AS relay-build
ARG TARGETARCH
# With --target below, only the relay gets this, not the macros that run during the build.
ENV RUSTFLAGS="-C linker=rust-lld"
RUN apk add --no-cache musl-dev clang llvm
# Not TARGET_CC: cc ignores it when the target is the builder's own and takes Alpine's gcc, whose compressed
# debug info the x86-64 rust-lld cannot read.
ENV CC=clang AR=llvm-ar CFLAGS="-ffreestanding"
WORKDIR /src
ADD --checksum=sha256:2887c0b247f0a09221be294dc30f32668dad29024b5be875d6d3cfcb8c7d17f6 \
    https://codeload.github.com/norifm/nori-sync/tar.gz/c039403301acc3f870afab3b5039a685696dd9a5 /tmp/relay.tar.gz
RUN tar -xzf /tmp/relay.tar.gz --strip-components=1 \
    && case "$TARGETARCH" in amd64) arch=x86_64 ;; arm64) arch=aarch64 ;; *) echo "no relay for $TARGETARCH" >&2; exit 1 ;; esac \
    && rustup target add "$arch-unknown-linux-musl" \
    && cargo build --locked --release -j4 -p nori-sync-server --target "$arch-unknown-linux-musl" \
    && mv "target/$arch-unknown-linux-musl/release/nori-sync-server" /usr/local/bin/

# Only what the image takes, so a cache of this stage holds a few megabytes instead of the compiler.
FROM scratch AS relay
COPY --from=relay-build /usr/local/bin/nori-sync-server /src/LICENSE /

FROM caddy:2-alpine
RUN apk add --no-cache bash \
    && adduser -D -u 1000 -H -s /sbin/nologin nori \
    && mkdir -p /srv/nori-web /var/lib/nori-sync \
    && chown 1000:1000 /var/lib/nori-sync
COPY --from=relay /nori-sync-server /usr/local/bin/
COPY --from=relay /LICENSE /usr/local/share/nori-sync/LICENSE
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
