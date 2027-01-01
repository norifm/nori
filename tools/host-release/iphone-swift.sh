#!/usr/bin/env bash
# Compile the app and widget sources with the release compiler, independently of Cargo.
set -euo pipefail
tooling="$(cd "$(dirname "$0")/../.." && pwd)"
mkdir -p build/iphone-obj
docker run --rm --init \
  -v "$PWD:/workspace:ro" \
  -v "$tooling:/tooling:ro" \
  -v "${NORI_APPLE_SDK_DIR:?}:/opt/nori-sdk:ro" \
  -v "$PWD/build/iphone-obj:/out" \
  swift:6.3.3-noble bash -euo pipefail -c '
    apt-get update -qq && apt-get install -y -qq --no-install-recommends python3 >/dev/null
    bash /tooling/tools/host-release/apple-swift.sh /opt/apple-swift
    NORI_IPHONE_SDK=/opt/nori-sdk/iPhoneOS26.5.sdk NORI_SWIFT_RESOURCES=/opt/apple-swift \
      python3 /tooling/tools/host-release/iphone.py --workspace /workspace --swift-only /out
    chmod -R a+rX /out
  '
