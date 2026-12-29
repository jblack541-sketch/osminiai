#!/usr/bin/env bash
# Build and package the OSminiAI release archive for Linux ARM64 (aarch64).
# Cross-builds on an x86_64 Linux host (needs gcc-aarch64-linux-gnu) or builds
# natively on an ARM64 host. The ARM64 archive holds the OSminiAI program, the
# ARM64 Tailscale helper and the same documents, skills and free-ai-stack kit as
# the x86_64 archive. It does not include the OSminiBrowser runtime or the
# VROOOM renderer, which are published for x86_64 only.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
if [[ -z "$VERSION" ]]; then
  echo "could not read package version from Cargo.toml" >&2
  exit 1
fi

DIST="$ROOT/dist/releases"
STAGE="$ROOT/dist/stage"
mkdir -p "$DIST" "$STAGE"

for f in README.md BENCHMARKS.md LICENSE COMMERCIAL-LICENSE.md THIRD_PARTY_NOTICES adapters.json \
  skills/page-snapshot.json skills/blender-preview.json skills/free-stack.json skills/setup-free-stack.json \
  free-ai-stack/AGENT-SETUP.md free-ai-stack/install.sh free-ai-stack/router/litellm_config.yaml; do
  if [[ ! -f "$f" ]]; then
    echo "missing required release file: $f" >&2
    exit 1
  fi
done

TARGET=aarch64-unknown-linux-gnu
if [[ "$(uname -m)" != aarch64 && "$(uname -m)" != arm64 ]]; then
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER:-aarch64-linux-gnu-gcc}"
fi
echo "Building Linux ARM64 release binary"
cargo build --release --locked --target "$TARGET"

NAME="osminiai-v${VERSION}-linux-arm64"
DIR="$STAGE/$NAME"
rm -rf "$DIR"
mkdir -p "$DIR"
cp "${CARGO_TARGET_DIR:-target}/$TARGET/release/osminiai" "$DIR/osminiai"
chmod 755 "$DIR/osminiai"

if [[ -n "${OSMINIAI_TAILNET_HELPER_DIR:-}" && -f "$OSMINIAI_TAILNET_HELPER_DIR/osminiai-tailnet" ]]; then
  cp "$OSMINIAI_TAILNET_HELPER_DIR/osminiai-tailnet" "$DIR/osminiai-tailnet"
elif command -v go >/dev/null 2>&1; then
  (cd "$ROOT/tailnet" && CGO_ENABLED=0 GOOS=linux GOARCH=arm64 GOTOOLCHAIN=auto go build -trimpath -ldflags "-s -w" -o "$DIR/osminiai-tailnet" ./helper)
else
  echo "cannot provide osminiai-tailnet: install Go or set OSMINIAI_TAILNET_HELPER_DIR" >&2
  exit 1
fi
chmod 755 "$DIR/osminiai-tailnet"

cp README.md BENCHMARKS.md LICENSE COMMERCIAL-LICENSE.md THIRD_PARTY_NOTICES adapters.json "$DIR/"
mkdir -p "$DIR/skills"
cp skills/*.json "$DIR/skills/"
mkdir -p "$DIR/free-ai-stack"
tar -C "$ROOT/free-ai-stack" \
  --exclude='.env' \
  --exclude='.venv' \
  --exclude='__pycache__' \
  --exclude='.modal-secret.env' \
  --exclude='router/.litellm_config.runtime.yaml' \
  --exclude='router/.litellm_config.cloud.yaml' \
  -cf - . | tar -C "$DIR/free-ai-stack" -xf -

tar -C "$STAGE" -czf "$DIST/$NAME.tar.gz" "$NAME"
echo "wrote $DIST/$NAME.tar.gz"
