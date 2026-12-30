#!/usr/bin/env bash
# Sign the unsigned Mini release APK with the ORIGINAL Mini release key and check
# that the signing certificate matches the pinned Mini release key fingerprint.
#
# Usage:
#   OSMINIAI_MINI_KEYSTORE=/path/to/key.jks OSMINIAI_MINI_KEY_ALIAS=alias \
#   OSMINIAI_MINI_STORE_PASSWORD=... OSMINIAI_MINI_KEY_PASSWORD=... \
#   scripts/sign-mini-release-apk.sh Mini-OSminiAI-companion-unsigned.apk [output.apk]
#
# Passwords are read from the environment (or from OSMINIAI_MINI_SIGNING_PROPS,
# a properties file kept outside the repository). Nothing secret is printed.
set -euo pipefail

EXPECT_CERT_SHA256="307c81a6f339bf65d57294052df90989f7e29cfa4ca95fb1491e3d1029459da7"
IN="${1:?usage: sign-mini-release-apk.sh <unsigned.apk> [output.apk]}"
OUT="${2:-Mini-OSminiAI-companion-v1.9.18.apk}"

if [ -n "${OSMINIAI_MINI_SIGNING_PROPS:-}" ] && [ -f "${OSMINIAI_MINI_SIGNING_PROPS}" ]; then
  while IFS='=' read -r k v; do
    case "$k" in
      OSMINIAI_MINI_KEYSTORE) export OSMINIAI_MINI_KEYSTORE="${OSMINIAI_MINI_KEYSTORE:-$v}" ;;
      OSMINIAI_MINI_KEY_ALIAS)  export OSMINIAI_MINI_KEY_ALIAS="${OSMINIAI_MINI_KEY_ALIAS:-$v}" ;;
      OSMINIAI_MINI_STORE_PASSWORD)  export OSMINIAI_MINI_STORE_PASSWORD="${OSMINIAI_MINI_STORE_PASSWORD:-$v}" ;;
      OSMINIAI_MINI_KEY_PASSWORD)  export OSMINIAI_MINI_KEY_PASSWORD="${OSMINIAI_MINI_KEY_PASSWORD:-$v}" ;;
    esac
  done < "$OSMINIAI_MINI_SIGNING_PROPS"
fi
: "${OSMINIAI_MINI_KEYSTORE:?set OSMINIAI_MINI_KEYSTORE}"
: "${OSMINIAI_MINI_KEY_ALIAS:?set OSMINIAI_MINI_KEY_ALIAS}"
: "${OSMINIAI_MINI_STORE_PASSWORD:?set OSMINIAI_MINI_STORE_PASSWORD}"
: "${OSMINIAI_MINI_KEY_PASSWORD:?set OSMINIAI_MINI_KEY_PASSWORD}"

find_tool() {
  local name="$1"
  if command -v "$name" >/dev/null 2>&1; then command -v "$name"; return; fi
  for d in "${ANDROID_HOME:-}" "${ANDROID_SDK_ROOT:-}" /var/tmp/android-sdk "$HOME/Android/Sdk" "$HOME/Library/Android/sdk"; do
    [ -n "$d" ] && [ -d "$d/build-tools" ] || continue
    local t
    t=$(ls -d "$d"/build-tools/*/ 2>/dev/null | sort -V | tail -n 1)
    if [ -n "$t" ] && [ -x "$t$name" ]; then echo "$t$name"; return; fi
  done
  echo "$name not found (install Android SDK build-tools)" >&2
  exit 1
}
APKSIGNER=$(find_tool apksigner)
ZIPALIGN=$(find_tool zipalign)

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
"$ZIPALIGN" -p -f 4 "$IN" "$TMP/aligned.apk"
"$APKSIGNER" sign \
  --ks "$OSMINIAI_MINI_KEYSTORE" --ks-key-alias "$OSMINIAI_MINI_KEY_ALIAS" \
  --ks-pass env:OSMINIAI_MINI_STORE_PASSWORD --key-pass env:OSMINIAI_MINI_KEY_PASSWORD \
  --v1-signing-enabled true --v2-signing-enabled true --v3-signing-enabled true \
  --out "$TMP/signed.apk" "$TMP/aligned.apk"

"$APKSIGNER" verify --verbose --print-certs "$TMP/signed.apk" > "$TMP/verify.txt"
GOT=$(grep -i "SHA-256 digest" "$TMP/verify.txt" | head -n 1 | awk '{print tolower($NF)}')
echo "Signed certificate SHA-256: $GOT"
echo "Pinned Mini release certificate SHA-256: $EXPECT_CERT_SHA256"
if [ "$GOT" != "$EXPECT_CERT_SHA256" ]; then
  echo "MISMATCH: this key is not the pinned Mini release key. Output not written." >&2
  exit 2
fi
cp "$TMP/signed.apk" "$OUT"
echo "OK: certificate matches the pinned Mini release key. Wrote $OUT"
sha256sum "$OUT"
