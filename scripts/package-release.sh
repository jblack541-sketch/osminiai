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
need_file adapters.json
need_file skills/page-snapshot.json
need_file skills/blender-preview.json

copy_common() {
  local dest="$1"
  cp README.md BENCHMARKS.md LICENSE COMMERCIAL-LICENSE.md adapters.json "$dest/"
  mkdir -p "$dest/skills"
  cp skills/*.json "$dest/skills/"
}

echo "Building Linux x86_64 release binary"
cargo build --release --locked --target x86_64-unknown-linux-gnu

LINUX_NAME="osminiai-v${VERSION}-linux-x86_64"
LINUX_DIR="$STAGE/$LINUX_NAME"
rm -rf "$LINUX_DIR"
mkdir -p "$LINUX_DIR"
cp "target/x86_64-unknown-linux-gnu/release/osminiai" "$LINUX_DIR/osminiai"
chmod 755 "$LINUX_DIR/osminiai"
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
  mkdir -p "$LINUX_DIR/osminibrowser"
  cp -a "$OSMINIBROWSER_RUNTIME_DIR"/. "$LINUX_DIR/osminibrowser/"
  echo "bundled OSminiBrowser runtime from $OSMINIBROWSER_RUNTIME_DIR into osminibrowser/"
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
  copy_common "$WIN_DIR"
  if [[ -n "${OSMINIBROWSER_RUNTIME_DIR:-}" && -d "$OSMINIBROWSER_RUNTIME_DIR" ]]; then
    mkdir -p "$WIN_DIR/osminibrowser"
    cp -a "$OSMINIBROWSER_RUNTIME_DIR"/. "$WIN_DIR/osminibrowser/"
    echo "bundled OSminiBrowser runtime from $OSMINIBROWSER_RUNTIME_DIR into osminibrowser/"
  fi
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
