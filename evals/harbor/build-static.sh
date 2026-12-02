#!/usr/bin/env bash
# Build a fully static `kodact` (musl) for Terminal-Bench task containers, which
# run many different Linux images. Uses Docker, so no musl toolchain is needed
# on the host.
#
#   evals/harbor/build-static.sh              # build
#   evals/harbor/build-static.sh --source-id  # print the id of the current source
#
# Output: target-static/release/kodact, and kodact.source next to it: the id of the
# source it was built from, which run.sh compares with the current one.
set -euo pipefail
repo="$(cd "$(dirname "$0")/../.." && pwd)"

# The committed crates and Cargo files, plus any uncommitted change to them.
source_id() {
  { git -C "$repo" rev-parse HEAD:crates HEAD:Cargo.toml HEAD:Cargo.lock
    git -C "$repo" diff HEAD -- crates Cargo.toml Cargo.lock
  } | sha1sum | cut -c1-12
}
if [ "${1:-}" = "--source-id" ]; then
  source_id
  exit 0
fi

id="$(source_id)"
# --network host: the container resolves names like this machine does (Docker's own DNS
# often fails on company networks). The kodact-cargo volume keeps downloaded crates between
# builds. The container runs as root: it writes kodact.source itself and gives target-static
# back to the user who ran this script.
# KODACT_HARBOR_CA_BUNDLE, the extra CAs the task containers trust, is trusted here too: behind a
# proxy that re-signs TLS, apk and cargo failed with "TLS: unspecified error" without it.
ca_mount=() ca_setup=""
if [ -n "${KODACT_HARBOR_CA_BUNDLE:-}" ]; then
  [ -f "$KODACT_HARBOR_CA_BUNDLE" ] || { echo "error: KODACT_HARBOR_CA_BUNDLE: $KODACT_HARBOR_CA_BUNDLE not found" >&2; exit 1; }
  ca_mount=(-v "$KODACT_HARBOR_CA_BUNDLE":/tmp/host-ca.crt:ro -e CARGO_HTTP_CAINFO=/etc/ssl/certs/ca-certificates.crt)
  ca_setup="cat /tmp/host-ca.crt >> /etc/ssl/certs/ca-certificates.crt &&"
fi
docker run --rm --network host -v "$repo":/src -w /src -v kodact-cargo:/usr/local/cargo/registry \
  ${ca_mount[@]+"${ca_mount[@]}"} -e CARGO_TARGET_DIR=/src/target-static rust:alpine sh -c "
    $ca_setup
    apk add --no-cache build-base >/dev/null &&
    cargo build --release --bin kodact &&
    echo $id > /src/target-static/release/kodact.source &&
    chown -R $(id -u):$(id -g) /src/target-static"
bin="$repo/target-static/release/kodact"
file "$bin" | grep -q 'static' || { echo "error: $bin is not statically linked" >&2; exit 1; }
"$bin" --version
