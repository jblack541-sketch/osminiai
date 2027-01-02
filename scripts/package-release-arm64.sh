#!/usr/bin/env bash
# Build and package the OSminiAI release archive for Linux ARM64 (aarch64).
# Cross-builds on an x86_64 Linux host (needs gcc-aarch64-linux-gnu) or builds
# natively on an ARM64 host. The ARM64 archive holds the OSminiAI program, the
# ARM64 Tailscale helper, the same documents, skills and free-ai-stack kit as
# the x86_64 archive, and (when OSMINIBROWSER_RUNTIME_DIR / VROOOM_ICD_DIR are
# set) the bundled Linux ARM64 OSminiBrowser runtime and VROOOM CPU Vulkan ICD.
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
  docs/agent-automation.md skills/uncapped-fps.json skills/page-snapshot.json skills/blender-preview.json skills/free-stack.json skills/setup-free-stack.json \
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
echo "Building Linux ARM64 release binary (osminiai, without desktop-gui)"
cargo build --release --locked --bin osminiai --target "$TARGET"

NAME="osminiai-v${VERSION}-linux-arm64"
DIR="$STAGE/$NAME"
rm -rf "$DIR"
mkdir -p "$DIR"
cp "${CARGO_TARGET_DIR:-target}/$TARGET/release/osminiai" "$DIR/osminiai"
chmod 755 "$DIR/osminiai"
if command -v readelf >/dev/null 2>&1; then
  if readelf -d "$DIR/osminiai" | grep '(NEEDED)' | grep -iE 'webkit2gtk|libgtk'; then
    echo "ERROR: ARM64 osminiai binary unexpectedly has GTK/WebKitGTK DT_NEEDED entries" >&2
    exit 1
  fi
fi

if [[ "${OSMINIAI_SKIP_DESKTOP:-0}" != "1" ]]; then
  echo "Building Linux ARM64 desktop GUI binary (osminiai-desktop)"
  cargo build --release --locked --bin osminiai-desktop --features desktop-gui --target "$TARGET"
  cp "${CARGO_TARGET_DIR:-target}/$TARGET/release/osminiai-desktop" "$DIR/osminiai-desktop"
  chmod 755 "$DIR/osminiai-desktop"
else
  echo "OSMINIAI_SKIP_DESKTOP=1: skipping osminiai-desktop ARM64 build" >&2
fi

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
mkdir -p "$DIR/skills" "$DIR/docs"
cp docs/agent-automation.md "$DIR/docs/"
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

if [[ -n "${OSMINIBROWSER_RUNTIME_DIR:-}" ]]; then
  if [[ ! -d "$OSMINIBROWSER_RUNTIME_DIR" ]]; then
    echo "OSMINIBROWSER_RUNTIME_DIR is set but is not an existing directory: $OSMINIBROWSER_RUNTIME_DIR" >&2
    exit 1
  fi
  if [[ ! ( -f "$OSMINIBROWSER_RUNTIME_DIR/headless_shell" && -x "$OSMINIBROWSER_RUNTIME_DIR/headless_shell" ) ]] \
    && [[ ! ( -f "$OSMINIBROWSER_RUNTIME_DIR/chrome-headless-shell" && -x "$OSMINIBROWSER_RUNTIME_DIR/chrome-headless-shell" ) ]]; then
    echo "OSMINIBROWSER_RUNTIME_DIR does not contain an executable headless_shell: $OSMINIBROWSER_RUNTIME_DIR" >&2
    exit 1
  fi
  python3 scripts/check-browser-payload.py linux "$OSMINIBROWSER_RUNTIME_DIR"
  mkdir -p "$DIR/osminibrowser"
  cp -a "$OSMINIBROWSER_RUNTIME_DIR"/. "$DIR/osminibrowser/"
  echo "bundled OSminiBrowser runtime from $OSMINIBROWSER_RUNTIME_DIR into osminibrowser/"
else
  echo "OSMINIBROWSER_RUNTIME_DIR is not set: the Linux ARM64 tarball will not include the bundled OSminiBrowser" >&2
fi

if [[ -n "${VROOOM_ICD_DIR:-}" ]]; then
  if [[ ! -d "$VROOOM_ICD_DIR" ]]; then
    echo "VROOOM_ICD_DIR is set but is not an existing directory: $VROOOM_ICD_DIR" >&2
    exit 1
  fi
  if [[ ! -f "$VROOOM_ICD_DIR/libvulkan_vrooom.stripped.so" && ! -f "$VROOOM_ICD_DIR/libvulkan_vrooom.so" ]]; then
    echo "VROOOM_ICD_DIR does not contain libvulkan_vrooom.stripped.so or libvulkan_vrooom.so: $VROOOM_ICD_DIR" >&2
    exit 1
  fi
  VROOOM_LICENSE_SRC=""
  if [[ -n "${VROOOM_LICENSE_FILE:-}" ]]; then
    if [[ ! -f "$VROOOM_LICENSE_FILE" ]]; then
      echo "VROOOM_LICENSE_FILE is set but does not exist: $VROOOM_LICENSE_FILE" >&2
      exit 1
    fi
    VROOOM_LICENSE_SRC="$VROOOM_LICENSE_FILE"
  else
    for candidate in "$VROOOM_ICD_DIR/LICENSE-VROOOM.txt" "$VROOOM_ICD_DIR/LICENSE.txt" "$VROOOM_ICD_DIR/LICENSE"; do
      if [[ -f "$candidate" ]]; then
        VROOOM_LICENSE_SRC="$candidate"
        break
      fi
    done
  fi
  if [[ -z "$VROOOM_LICENSE_SRC" ]]; then
    echo "no VROOOM license found in $VROOOM_ICD_DIR (LICENSE, LICENSE.txt, or LICENSE-VROOOM.txt); set VROOOM_LICENSE_FILE to the Apache-2.0 license" >&2
    exit 1
  fi
  mkdir -p "$DIR/vrooom"
  if [[ -f "$VROOOM_ICD_DIR/libvulkan_vrooom.stripped.so" ]]; then
    cp "$VROOOM_ICD_DIR/libvulkan_vrooom.stripped.so" "$DIR/vrooom/libvulkan_vrooom.so"
  else
    cp "$VROOOM_ICD_DIR/libvulkan_vrooom.so" "$DIR/vrooom/libvulkan_vrooom.so"
  fi
  VROOOM_API_VERSION="1.4.369"
  if [[ -f "$VROOOM_ICD_DIR/vrooom_icd.json" ]]; then
    parsed_api_version="$(sed -n 's/.*"api_version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$VROOOM_ICD_DIR/vrooom_icd.json" | head -n 1)"
    if [[ -n "$parsed_api_version" ]]; then
      VROOOM_API_VERSION="$parsed_api_version"
    fi
  elif [[ -f "$VROOOM_ICD_DIR/vrooom_icd.aarch64.json" ]]; then
    parsed_api_version="$(sed -n 's/.*"api_version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$VROOOM_ICD_DIR/vrooom_icd.aarch64.json" | head -n 1)"
    if [[ -n "$parsed_api_version" ]]; then
      VROOOM_API_VERSION="$parsed_api_version"
    fi
  fi
  printf '{"file_format_version": "1.0.1", "ICD": {"library_path": "./libvulkan_vrooom.so", "api_version": "%s", "library_arch": "64"}}\n' \
    "$VROOOM_API_VERSION" > "$DIR/vrooom/vrooom_icd.json"
  cp "$VROOOM_LICENSE_SRC" "$DIR/vrooom/LICENSE-VROOOM.txt"
  echo "bundled VROOOM ICD from $VROOOM_ICD_DIR into vrooom/ (libvulkan_vrooom.so, vrooom_icd.json, LICENSE-VROOOM.txt)"
else
  echo "VROOOM_ICD_DIR is not set: the Linux ARM64 tarball will not include the VROOOM Vulkan CPU renderer; auto will fall back to SwiftShader" >&2
fi

tar -C "$STAGE" -czf "$DIST/$NAME.tar.gz" "$NAME"
echo "wrote $DIST/$NAME.tar.gz"
