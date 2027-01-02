#!/usr/bin/env bash
# Build and package OSminiAI release archives for Linux x86_64 and, when the
# MinGW toolchain is present, Windows x86_64.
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
RELEASES="$ROOT/releases"
mkdir -p "$DIST" "$STAGE" "$RELEASES"

need_file() {
  if [[ ! -f "$1" ]]; then
    echo "missing required release file: $1" >&2
    exit 1
  fi
}

need_file README.md
need_file BENCHMARKS.md
need_file LICENSE
need_file COMMERCIAL-LICENSE.md
need_file THIRD_PARTY_NOTICES
need_file adapters.json
need_file docs/agent-automation.md
need_file skills/uncapped-fps.json
need_file skills/page-snapshot.json
need_file skills/blender-preview.json
need_file skills/free-stack.json
need_file skills/setup-free-stack.json
need_file free-ai-stack/AGENT-SETUP.md
need_file free-ai-stack/install.sh
need_file free-ai-stack/router/litellm_config.yaml

# The built-in Tailscale helper (tailnet/) ships beside the OSminiAI program.
# OSMINIAI_TAILNET_HELPER_DIR may point at prebuilt osminiai-tailnet / osminiai-tailnet.exe files.
build_tailnet_helper() {
  local goos="$1" name="$2" dest="$3"
  if [[ -n "${OSMINIAI_TAILNET_HELPER_DIR:-}" && -f "$OSMINIAI_TAILNET_HELPER_DIR/$name" ]]; then
    cp "$OSMINIAI_TAILNET_HELPER_DIR/$name" "$dest"
  elif command -v go >/dev/null 2>&1; then
    (cd "$ROOT/tailnet" && CGO_ENABLED=0 GOOS="$goos" GOARCH=amd64 GOTOOLCHAIN=auto go build -trimpath -ldflags "-s -w" -o "$dest" ./helper)
  else
    echo "cannot provide $name: install Go or set OSMINIAI_TAILNET_HELPER_DIR to a folder with the prebuilt helper" >&2
    exit 1
  fi
  chmod 755 "$dest"
  echo "bundled $name beside the OSminiAI program"
}

copy_common() {
  local dest="$1"
  cp README.md BENCHMARKS.md LICENSE COMMERCIAL-LICENSE.md THIRD_PARTY_NOTICES adapters.json "$dest/"
  mkdir -p "$dest/skills" "$dest/docs"
  cp docs/agent-automation.md "$dest/docs/"
  cp skills/*.json "$dest/skills/"
  mkdir -p "$dest/free-ai-stack"
  tar -C "$ROOT/free-ai-stack" \
    --exclude='.env' \
    --exclude='.venv' \
    --exclude='__pycache__' \
    --exclude='.modal-secret.env' \
    --exclude='router/.litellm_config.runtime.yaml' \
    --exclude='router/.litellm_config.cloud.yaml' \
    -cf - . | tar -C "$dest/free-ai-stack" -xf -
}

echo "Building Linux x86_64 release binary (osminiai, without desktop-gui)"
cargo build --release --locked --bin osminiai --target x86_64-unknown-linux-gnu

LINUX_NAME="osminiai-v${VERSION}-linux-x86_64"
LINUX_DIR="$STAGE/$LINUX_NAME"
rm -rf "$LINUX_DIR"
mkdir -p "$LINUX_DIR"
cp "${CARGO_TARGET_DIR:-target}/x86_64-unknown-linux-gnu/release/osminiai" "$LINUX_DIR/osminiai"
chmod 755 "$LINUX_DIR/osminiai"
if command -v readelf >/dev/null 2>&1; then
  if readelf -d "$LINUX_DIR/osminiai" | grep '(NEEDED)' | grep -iE 'webkit2gtk|libgtk'; then
    echo "ERROR: osminiai binary unexpectedly has GTK/WebKitGTK DT_NEEDED entries" >&2
    exit 1
  fi
fi
echo "Building Linux x86_64 desktop GUI binary (osminiai-desktop)"
cargo build --release --locked --bin osminiai-desktop --features desktop-gui --target x86_64-unknown-linux-gnu
cp "${CARGO_TARGET_DIR:-target}/x86_64-unknown-linux-gnu/release/osminiai-desktop" "$LINUX_DIR/osminiai-desktop"
chmod 755 "$LINUX_DIR/osminiai-desktop"
build_tailnet_helper linux osminiai-tailnet "$LINUX_DIR/osminiai-tailnet"
copy_common "$LINUX_DIR"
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
  mkdir -p "$LINUX_DIR/osminibrowser"
  cp -a "$OSMINIBROWSER_RUNTIME_DIR"/. "$LINUX_DIR/osminibrowser/"
  echo "bundled OSminiBrowser runtime from $OSMINIBROWSER_RUNTIME_DIR into osminibrowser/"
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
  mkdir -p "$LINUX_DIR/vrooom"
  if [[ -f "$VROOOM_ICD_DIR/libvulkan_vrooom.stripped.so" ]]; then
    cp "$VROOOM_ICD_DIR/libvulkan_vrooom.stripped.so" "$LINUX_DIR/vrooom/libvulkan_vrooom.so"
  else
    cp "$VROOOM_ICD_DIR/libvulkan_vrooom.so" "$LINUX_DIR/vrooom/libvulkan_vrooom.so"
  fi
  VROOOM_API_VERSION="1.4.369"
  if [[ -f "$VROOOM_ICD_DIR/vrooom_icd.json" ]]; then
    parsed_api_version="$(sed -n 's/.*"api_version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$VROOOM_ICD_DIR/vrooom_icd.json" | head -n 1)"
    if [[ -n "$parsed_api_version" ]]; then
      VROOOM_API_VERSION="$parsed_api_version"
    fi
  fi
  printf '{"file_format_version": "1.0.1", "ICD": {"library_path": "./libvulkan_vrooom.so", "api_version": "%s", "library_arch": "64"}}\n' \
    "$VROOOM_API_VERSION" > "$LINUX_DIR/vrooom/vrooom_icd.json"
  cp "$VROOOM_LICENSE_SRC" "$LINUX_DIR/vrooom/LICENSE-VROOOM.txt"
  echo "bundled VROOOM ICD from $VROOOM_ICD_DIR into vrooom/ (libvulkan_vrooom.so, vrooom_icd.json, LICENSE-VROOOM.txt)"
else
  echo "VROOOM_ICD_DIR is not set: the Linux tarball will not include the VROOOM Vulkan CPU renderer; auto will fall back to SwiftShader" >&2
fi
tar -C "$STAGE" -czf "$DIST/${LINUX_NAME}.tar.gz" "$LINUX_NAME"
echo "wrote $DIST/${LINUX_NAME}.tar.gz"

WINDOWS_BUILT=0
if command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 \
  && rustup target list --installed | grep -qx 'x86_64-pc-windows-gnu'; then
  echo "Cross-compiling Windows x86_64 release binary"
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}"
  cargo build --release --locked --bins --features desktop-gui --target x86_64-pc-windows-gnu
  WIN_NAME="osminiai-v${VERSION}-win64"
  WIN_DIR="$STAGE/$WIN_NAME"
  rm -rf "$WIN_DIR"
  mkdir -p "$WIN_DIR"
  cp "target/x86_64-pc-windows-gnu/release/osminiai.exe" "$WIN_DIR/osminiai.exe"
  cp "target/x86_64-pc-windows-gnu/release/OSminiAI-Desktop.exe" "$WIN_DIR/OSminiAI-Desktop.exe"
  build_tailnet_helper windows osminiai-tailnet.exe "$WIN_DIR/osminiai-tailnet.exe"
  copy_common "$WIN_DIR"
  if [[ -n "${OSMINIBROWSER_RUNTIME_DIR_WINDOWS:-}" ]]; then
    [[ -d "$OSMINIBROWSER_RUNTIME_DIR_WINDOWS" ]] || { echo "Missing Windows browser directory" >&2; exit 1; }
    python3 scripts/check-browser-payload.py windows "$OSMINIBROWSER_RUNTIME_DIR_WINDOWS"
    mkdir -p "$WIN_DIR/osminibrowser"
    cp -a "$OSMINIBROWSER_RUNTIME_DIR_WINDOWS"/. "$WIN_DIR/osminibrowser/"
    echo "bundled OSminiBrowser runtime from $OSMINIBROWSER_RUNTIME_DIR_WINDOWS into osminibrowser/"
  fi
  # VROOOM is a Linux-only Vulkan CPU renderer: it is never bundled into the
  # Windows zip, even when VROOOM_ICD_DIR is set.
  rm -f "$DIST/${WIN_NAME}.zip"
  (cd "$STAGE" && zip -qr "$DIST/${WIN_NAME}.zip" "$WIN_NAME")
  echo "wrote $DIST/${WIN_NAME}.zip"
  WINDOWS_BUILT=1
else
  echo "Windows archive skipped: x86_64-w64-mingw32-gcc or the x86_64-pc-windows-gnu Rust target is unavailable" >&2
fi

(
  cd "$DIST"
  shopt -s nullglob
  archives=(osminiai-v"${VERSION}"-*.tar.gz osminiai-v"${VERSION}"-*.zip)
  if [[ ${#archives[@]} -eq 0 ]]; then
    echo "no release archives were produced" >&2
    exit 1
  fi
  sha256sum "${archives[@]}" > SHA256SUMS.txt
)

cp -f "$DIST"/osminiai-v"${VERSION}"-*.tar.gz "$RELEASES/" 2>/dev/null || true
cp -f "$DIST"/osminiai-v"${VERSION}"-*.zip "$RELEASES/" 2>/dev/null || true
cp -f "$DIST/SHA256SUMS.txt" "$RELEASES/SHA256SUMS.txt"

echo
echo "Release archives:"
ls -l "$DIST"
echo
echo "SHA256SUMS.txt:"
cat "$DIST/SHA256SUMS.txt"

if [[ "$WINDOWS_BUILT" -eq 0 ]]; then
  echo "Linux archive is ready. Re-run this script after installing mingw-w64 to add the Windows zip."
fi
