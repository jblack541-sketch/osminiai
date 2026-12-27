#!/bin/sh
set -eu
HOME=$(mktemp -d)
export HOME OSMINIAI_HOME="$HOME/.osminiai" OSMINIAI_PREFIX="$HOME/.local"
trap 'rm -rf "$HOME"' EXIT
installer=$(dirname "$0")/install.sh
mkdir -p "$HOME/mock" "$OSMINIAI_PREFIX/bin"
printf '#!/bin/sh\necho Darwin\n' > "$HOME/mock/uname"
chmod +x "$HOME/mock/uname"
if PATH="$HOME/mock:$PATH" sh "$installer" > "$HOME/log" 2>&1; then exit 1; fi
grep -q 'does not support macOS yet' "$HOME/log"
launcher=$OSMINIAI_PREFIX/bin/osminiai
echo '# OSminiAI managed launcher' > "$launcher"
echo original > "$launcher.backup-123-456"
sh "$installer" --uninstall
grep -qx original "$launcher"
test ! -e "$launcher.backup-123-456"
sh "$installer" --uninstall
grep -qx original "$launcher"
