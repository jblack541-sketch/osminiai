#!/usr/bin/env bash
# Reproducibly assemble the pinned Linux ARM64 runtime archives for OSminiAI:
#   - osminibrowser-linux-arm64.zip (open-source Chromium 153.0.8010.12 headless_shell,
#     Microsoft Playwright rev 1243, BSD-3-Clause + Apache-2.0)
#   - vrooom-linux-arm64.zip (Google VROOOM v0.1.0 linux-aarch64, Apache-2.0)
#   - RUNTIME-ARM64-SHA256SUMS.txt
set -euo pipefail

OUT_DIR="${1:-$(pwd)/arm64-runtimes}"
CACHE_DIR="${2:-$OUT_DIR/upstream}"
mkdir -p "$OUT_DIR" "$CACHE_DIR"

PW_REV="1243"
PW_URL="https://cdn.playwright.dev/builds/chromium/${PW_REV}/chromium-headless-shell-linux-arm64.zip"
PW_SHA256="3a2bc2c354fb66615ee329c2ab13cd1312b40294798bea04c5dc0053caa6b881"

VROOOM_VER="v0.1.0"
VROOOM_URL="https://github.com/google/vrooom/releases/download/${VROOOM_VER}/vrooom-${VROOOM_VER}-linux-aarch64.tar.gz"
VROOOM_SHA256="5b50be070367598538f552332e1c0d948a4f4e11631af9595f716ffa26bef4d3"

PW_ARCHIVE="$CACHE_DIR/chromium-headless-shell-linux-arm64-${PW_REV}.zip"
VROOOM_ARCHIVE="$CACHE_DIR/vrooom-${VROOOM_VER}-linux-aarch64.tar.gz"

if [[ ! -f "$PW_ARCHIVE" ]]; then
  curl -fSL --retry 3 "$PW_URL" -o "$PW_ARCHIVE"
fi
echo "${PW_SHA256}  ${PW_ARCHIVE}" | sha256sum -c -

if [[ ! -f "$VROOOM_ARCHIVE" ]]; then
  curl -fSL --retry 3 "$VROOOM_URL" -o "$VROOOM_ARCHIVE"
fi
echo "${VROOOM_SHA256}  ${VROOOM_ARCHIVE}" | sha256sum -c -

STAGE="$OUT_DIR/stage"
rm -rf "$STAGE"
mkdir -p "$STAGE/osminibrowser-linux-arm64" "$STAGE/vrooom-linux-arm64" "$STAGE/vrooom-raw"

# Assemble osminibrowser-linux-arm64
unzip -q "$PW_ARCHIVE" -d "$STAGE/pw-raw"
cp -a "$STAGE/pw-raw/chrome-linux"/. "$STAGE/osminibrowser-linux-arm64/"
chmod 755 "$STAGE/osminibrowser-linux-arm64/headless_shell"
cat > "$STAGE/osminibrowser-linux-arm64/LICENSE" <<'EOF'
// Copyright 2015 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
EOF

# Assemble vrooom-linux-arm64
tar -xzf "$VROOOM_ARCHIVE" -C "$STAGE/vrooom-raw"
cp "$STAGE/vrooom-raw/libvulkan_vrooom.so" "$STAGE/vrooom-linux-arm64/libvulkan_vrooom.so"
chmod 755 "$STAGE/vrooom-linux-arm64/libvulkan_vrooom.so"
cp "$STAGE/vrooom-raw/LICENSE" "$STAGE/vrooom-linux-arm64/LICENSE-VROOOM.txt"
API_VER="$(sed -n 's/.*"api_version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$STAGE/vrooom-raw/vrooom_icd.aarch64.json" | head -n 1)"
API_VER="${API_VER:-1.4.369}"
printf '{"file_format_version": "1.0.1", "ICD": {"library_path": "./libvulkan_vrooom.so", "api_version": "%s", "library_arch": "64"}}\n'   "$API_VER" > "$STAGE/vrooom-linux-arm64/vrooom_icd.json"

# Deterministic zip creation via Python stdlib (no external zip binary needed)
python3 - "$STAGE" "$OUT_DIR" <<'PYEOF'
import os, stat, sys, zipfile
from pathlib import Path

stage = Path(sys.argv[1])
out_dir = Path(sys.argv[2])

def pack_deterministic(src_dir: Path, zip_path: Path):
    if zip_path.exists():
        zip_path.unlink()
    files = sorted(p for p in src_dir.rglob("*") if p.is_file())
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        for p in files:
            rel = p.relative_to(src_dir).as_posix()
            st = p.stat()
            mode = 0o100755 if (st.st_mode & 0o111) else 0o100644
            zi = zipfile.ZipInfo(filename=rel, date_time=(2026, 12, 29, 0, 0, 0))
            zi.compress_type = zipfile.ZIP_DEFLATED
            zi.create_system = 3  # Unix
            zi.external_attr = mode << 16
            zf.writestr(zi, p.read_bytes())

pack_deterministic(stage / "osminibrowser-linux-arm64", out_dir / "osminibrowser-linux-arm64.zip")
pack_deterministic(stage / "vrooom-linux-arm64", out_dir / "vrooom-linux-arm64.zip")
PYEOF

(
  cd "$OUT_DIR"
  sha256sum osminibrowser-linux-arm64.zip vrooom-linux-arm64.zip > RUNTIME-ARM64-SHA256SUMS.txt
  cat RUNTIME-ARM64-SHA256SUMS.txt
)
