#!/usr/bin/env bash
set -eu
cd "$(dirname "$0")"
export TMPDIR=${TMPDIR:-/var/tmp} GOTOOLCHAIN=auto
if [[ -n ${JAVA_HOME:-} ]]; then export PATH="$JAVA_HOME/bin:$PATH"; fi
out=${OUT_DIR:-/var/tmp/osminiai-phone-connect-artifacts/tailnet}
mkdir -p "$out" ../android/app/libs
for platform in linux windows; do
  suffix=""
  if [[ $platform == windows ]]; then suffix=.exe; fi
  CGO_ENABLED=0 GOARCH=amd64 GOOS=$platform go build -ldflags "-s -w" -o "$out/osminiai-tailnet$suffix" ./helper
done
gomobile bind -target=android/arm64,android/arm -androidapi 26 -o ../android/app/libs/minitailnet.aar ./android
