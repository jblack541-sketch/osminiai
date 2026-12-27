#!/bin/sh
set -eu
base=/var/tmp/osminiai-easy-install-home
mkdir -p "$base"
HOME=$(mktemp -d "$base/install.XXXXXXXX")
export HOME USERPROFILE="$HOME" TMPDIR="$HOME" CODEX_HOME="$HOME/.codex" CLAUDE_CONFIG_DIR="$HOME/.claude" GEMINI_CLI_HOME="$HOME" XDG_CONFIG_HOME="$HOME/.config" APPDATA="$HOME/app" LOCALAPPDATA="$HOME/local" OSMINIAI_NO_UPDATE=1
trap 'rm -rf "$HOME"' EXIT
installer=$(dirname "$0")/install.sh
mkdir -p "$HOME/.local/bin" "$HOME/.osminiai"
touch "$HOME/.bashrc" "$HOME/.osminiai/keep"
launcher=$HOME/.local/bin/osminiai
echo existing > "$launcher"
export OSMINIAI_VERSION=${OSMINIAI_VERSION:-1.8.6}
sh "$installer"
grep existing "$launcher".backup-*
"$launcher" --version | grep -F "$OSMINIAI_VERSION"
test -d "$HOME/.local/share/osminiai/current/osminibrowser"
sh < "$installer"
test "$(grep -c '>>> OSminiAI' "$HOME/.profile")" = 1
sh "$installer" --uninstall
grep -qx existing "$launcher"
test ! -e "$HOME/.local/share/osminiai/current"
test -e "$HOME/.osminiai/keep"
! grep OSminiAI "$HOME/.bashrc"
