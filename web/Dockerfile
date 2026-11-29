# The built web client (web/dist from web/build.sh).
# Default stage is a runnable non-root HTTP server on port 8080; `--target files` holds only the static files.

FROM scratch AS files
COPY dist/ /

FROM caddy:2-alpine
RUN adduser -D -u 1000 -H -s /sbin/nologin nori \
    && mkdir -p /srv/nori-web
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
