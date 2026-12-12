#!/bin/sh
# Configures and runs Caddy for the nori web client container.
set -eu

fail() {
  echo "nori-web: error: $*" >&2
  exit 1
}

parse_bool() {
  name="$1"
  val="$(printf '%s' "${2:-}" | tr '[:upper:]' '[:lower:]')"
  case "$val" in
    ""|"false"|"0"|"no") echo "false" ;;
    "true"|"1"|"yes") echo "true" ;;
    *) fail "$name must be true or false (got '$2')" ;;
  esac
}

json_quote() {
  VAL="$1" awk 'BEGIN {
    s = ENVIRON["VAL"]
    out = "\""
    n = length(s)
    for (i = 1; i <= n; i++) {
      c = substr(s, i, 1)
      if (c == "\\") out = out "\\\\"
      else if (c == "\"") out = out "\\\""
      else if (c == "\r") out = out "\\r"
      else if (c == "\n") out = out "\\n"
      else if (c == "\t") out = out "\\t"
      else out = out c
    }
    printf "%s\"", out
  }'
}

validate_origin() {
  name="$1"
  raw="${2%/}"
  case "$raw" in
    http://*) rest="${raw#http://}" ;;
    https://*) rest="${raw#https://}" ;;
    *) fail "$name must start with http:// or https:// (for example http://navidrome:4533)" ;;
  esac
  if [ -z "$rest" ]; then
    fail "$name is missing a host"
  fi
  if ! printf '%s' "$rest" | grep -Eq '^[]A-Za-z0-9._:[-]+$'; then
    fail "$name must be an origin without a path or spaces (for example http://navidrome:4533)"
  fi
  printf '%s' "$raw"
}

PORT="${PORT:-8080}"
if ! printf '%s' "$PORT" | grep -Eq '^[0-9]+$' || [ "$PORT" -lt 1 ] || [ "$PORT" -gt 65535 ]; then
  fail "PORT must be a number between 1 and 65535"
fi

NAVIDROME_URL=""
if [ -n "${NORI_NAVIDROME_URL:-}" ]; then
  NAVIDROME_URL="$(validate_origin NORI_NAVIDROME_URL "$NORI_NAVIDROME_URL")"
fi

SERVER_URL=""
if [ -n "${NORI_SERVER_URL:-}" ]; then
  SERVER_URL="$(validate_origin NORI_SERVER_URL "$NORI_SERVER_URL")"
fi

PROXY_ALL="$(parse_bool NORI_NAVIDROME_PROXY_ALL "${NORI_NAVIDROME_PROXY_ALL:-false}")"
if [ "$PROXY_ALL" = "true" ] && [ -z "$NAVIDROME_URL" ]; then
  fail "NORI_NAVIDROME_PROXY_ALL=true requires NORI_NAVIDROME_URL to be set"
fi

AUTO_LOGIN="$(parse_bool NORI_DANGEROUS_AUTO_LOGIN "${NORI_DANGEROUS_AUTO_LOGIN:-false}")"
AUTO_USER="${NORI_DANGEROUS_USER:-}"
AUTO_PASS="${NORI_DANGEROUS_PASSWORD:-}"
AUTO_URL=""
if [ "$AUTO_LOGIN" = "true" ]; then
  [ -n "$AUTO_USER" ] || fail "NORI_DANGEROUS_AUTO_LOGIN=true requires NORI_DANGEROUS_USER"
  [ -n "$AUTO_PASS" ] || fail "NORI_DANGEROUS_AUTO_LOGIN=true requires NORI_DANGEROUS_PASSWORD"
  if [ -n "${NORI_DANGEROUS_SERVER_URL:-}" ]; then
    AUTO_URL="$(validate_origin NORI_DANGEROUS_SERVER_URL "$NORI_DANGEROUS_SERVER_URL")"
  elif [ -z "$NAVIDROME_URL" ] && [ -z "$SERVER_URL" ]; then
    fail "NORI_DANGEROUS_AUTO_LOGIN=true requires NORI_NAVIDROME_URL, NORI_SERVER_URL or NORI_DANGEROUS_SERVER_URL"
  fi
  echo "nori-web: WARNING: NORI_DANGEROUS_AUTO_LOGIN is enabled for user '$AUTO_USER'. Anyone who can reach this URL will be signed in automatically. Use only on a private network, VPN, or behind SSO." >&2
fi

SKIP_SETUP="$(parse_bool NORI_SKIP_SETUP "${NORI_SKIP_SETUP:-false}")"
SKIP_WELCOME="$(parse_bool NORI_SKIP_WELCOME "${NORI_SKIP_WELCOME:-false}")"
SETTINGS="${NORI_SETTINGS:-}"
if [ -n "$SETTINGS" ] && ! printf '%s' "$SETTINGS" | grep -Eq '^[A-Za-z0-9_]+=[^,=]+(,[A-Za-z0-9_]+=[^,=]+)*$'; then
  fail "NORI_SETTINGS must be name=value pairs separated by commas (for example autoMix=DJ,theme=DARK)"
fi

CFG_DIR="/tmp/nori-cfg"
mkdir -p "$CFG_DIR" /tmp/caddy-config /tmp/caddy-data
chmod 700 "$CFG_DIR"

# Build /tmp/nori-cfg/nori-config.json without interpolating secrets into the Caddyfile.
config_parts=""
if [ "$PROXY_ALL" = "true" ]; then
  config_parts='"navidromeUi":true'
fi
if [ "$AUTO_LOGIN" = "true" ]; then
  auto_json="\"user\":$(json_quote "$AUTO_USER"),\"password\":$(json_quote "$AUTO_PASS")"
  if [ -n "$AUTO_URL" ]; then
    auto_json="\"url\":$(json_quote "$AUTO_URL"),$auto_json"
  fi
  if [ -n "$config_parts" ]; then
    config_parts="$config_parts,\"autoLogin\":{$auto_json}"
  else
    config_parts="\"autoLogin\":{$auto_json}"
  fi
fi
if [ "$SKIP_SETUP" = "true" ]; then
  config_parts="${config_parts:+$config_parts,}\"skipSetup\":true"
fi
if [ "$SKIP_WELCOME" = "true" ]; then
  config_parts="${config_parts:+$config_parts,}\"skipWelcome\":true"
fi
if [ -n "$SERVER_URL" ]; then
  config_parts="${config_parts:+$config_parts,}\"server\":$(json_quote "$SERVER_URL")"
fi
if [ -n "$SETTINGS" ]; then
  config_parts="${config_parts:+$config_parts,}\"settings\":$(json_quote "$SETTINGS")"
fi
umask 077
printf '{%s}\n' "$config_parts" > "$CFG_DIR/nori-config.json"

proxy_opts=""
case "$NAVIDROME_URL" in
  https://*) proxy_opts="header_up Host {upstream_hostport}" ;;
esac

CADDYFILE="/tmp/Caddyfile"
{
  cat <<EOF
{
	admin off
	auto_https off
}

:${PORT} {
	handle /healthz {
		header Content-Type "text/plain; charset=utf-8"
		header Cache-Control "no-store"
		respond "ok" 200
	}

	handle /nori-config.json {
		header Content-Type "application/json; charset=utf-8"
		header Cache-Control "no-store, max-age=0"
		header Pragma "no-cache"
		header X-Content-Type-Options "nosniff"
		root * ${CFG_DIR}
		file_server
	}
EOF

  if [ -n "$NAVIDROME_URL" ]; then
    cat <<EOF

	@subsonic path /rest/* /nori/* /auth/login /api/playlist/*/image
	handle @subsonic {
		reverse_proxy ${NAVIDROME_URL} {
			flush_interval -1
			${proxy_opts}
		}
	}
EOF
  fi

  if [ "$PROXY_ALL" = "true" ]; then
    cat <<EOF

	@navi_redir path /navi /navi/
	handle @navi_redir {
		redir * /app/ 302
	}

	@navi_all path /app /app/* /auth/* /api/* /share/* /ping
	handle @navi_all {
		reverse_proxy ${NAVIDROME_URL} {
			flush_interval -1
			${proxy_opts}
		}
	}
EOF
  fi

  cat <<EOF

	handle {
		root * /srv/nori-web
		header X-Content-Type-Options "nosniff"
		header Referrer-Policy "no-referrer"
		header X-Frame-Options "SAMEORIGIN"
		@immutable path /assets/*
		header @immutable Cache-Control "public, max-age=31536000, immutable"
		@revalidate path / /index.html /sw.js /decoder.js /pkg/*
		header @revalidate Cache-Control "no-cache"
		file_server {
			precompressed br gzip
		}
	}
}
EOF
} > "$CADDYFILE"

if [ -n "$NAVIDROME_URL" ]; then
  if [ "$PROXY_ALL" = "true" ]; then
    echo "nori-web: listening on :$PORT (proxying Subsonic/nori APIs and Navidrome UI at /navi -> $NAVIDROME_URL)" >&2
  else
    echo "nori-web: listening on :$PORT (proxying Subsonic and playlist uploads -> $NAVIDROME_URL)" >&2
  fi
else
  echo "nori-web: listening on :$PORT (standalone web player)" >&2
fi

exec caddy run --config "$CADDYFILE" --adapter caddyfile
