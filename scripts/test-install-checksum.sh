#!/bin/sh
# Checksum regression tests for install.sh: a cached version must never be
# activated when the published SHA256SUMS.txt does not match it.
# Usage: test-install-checksum.sh RELEASE_DIR WORK_DIR
#   RELEASE_DIR  extracted Linux release (folder containing the osminiai binary)
#   WORK_DIR     scratch dir; fake repos go in WORK_DIR/linux-repo, temp HOMEs in WORK_DIR/home.*
set -eu
src=${1:?release dir}
work=${2:?work dir}
installer=$(cd "$(dirname "$0")" && pwd)/install.sh
repo=$work/linux-repo
rm -rf "$repo"
mkdir -p "$repo"

stage=$(mktemp -d "$work/stage.XXXXXXXX")
for ver in 9.0.0 9.0.1 9.0.2; do
  name=osminiai-v$ver-linux-x86_64
  cp -a "$src" "$stage/$name"
  echo "$ver" > "$stage/$name/FAKE-RELEASE"
  tar -czf "$stage/$name.tar.gz" -C "$stage" "$name"
  for kind in good bad noentry nosums; do
    mkdir -p "$repo/$kind/v$ver"
    cp "$stage/$name.tar.gz" "$repo/$kind/v$ver/"
  done
  (cd "$stage" && sha256sum "$name.tar.gz") > "$repo/good/v$ver/SHA256SUMS.txt"
  printf '%064d  %s\n' 0 "$name.tar.gz" > "$repo/bad/v$ver/SHA256SUMS.txt"
  (cd "$stage" && sha256sum "$name.tar.gz" | sed 's/linux-x86_64/other/') > "$repo/noentry/v$ver/SHA256SUMS.txt"
done
rm -rf "$stage"

HOME=$(mktemp -d "$work/home.XXXXXXXX")
export HOME OSMINIAI_NO_PATH=1 OSMINIAI_NO_UPDATE=1
root=$HOME/.local/share/osminiai
fails=0

run() { # run KIND VERSION -> installer exit status, output to $HOME/last.log
  OSMINIAI_DOWNLOAD_BASE=file://$repo/$1 sh "$installer" --version "$2" > "$HOME/last.log" 2>&1
}
cur() { cat "$root/current/.osminiai-version" 2>/dev/null || echo none; }
check() { # check DESC CONDITION...
  desc=$1; shift
  if "$@"; then echo "PASS: $desc"; else echo "FAIL: $desc"; sed 's/^/    /' "$HOME/last.log"; fails=$((fails + 1)); fi
}
ok() { run "$@"; }
refused() { ! run "$@"; }
eq() { [ "$1" = "$2" ]; }
notmp() { ! ls -d "$root"/.install.* >/dev/null 2>&1; }
marker_ok() { [ "$(cat "$root/versions/$1/.osminiai-archive-sha256")" = "$(cut -d' ' -f1 "$repo/good/v$1/SHA256SUMS.txt")" ]; }

check 'fresh install 9.0.0 (good sums)' ok good 9.0.0
check '  current is 9.0.0' eq "$(cur)" 9.0.0
check '  marker records archive hash' marker_ok 9.0.0
check '  launcher runs' sh -c '"$HOME/.local/bin/osminiai" --version >/dev/null'

check 'cached reinstall 9.0.0 (good sums)' ok good 9.0.0
check 'cached active 9.0.0 with bad sums refused' refused bad 9.0.0
check '  error message' grep -q 'does not match the published SHA256SUMS' "$HOME/last.log"
check 'upgrade to 9.0.1 (good sums)' ok good 9.0.1
check '  current is 9.0.1' eq "$(cur)" 9.0.1
check 'pin back to cached 9.0.0 with bad sums refused' refused bad 9.0.0
check '  current still 9.0.1' eq "$(cur)" 9.0.1
check 'pin back to cached 9.0.0 with missing SHA256SUMS refused' refused nosums 9.0.0
check '  current still 9.0.1' eq "$(cur)" 9.0.1
check 'pin back to cached 9.0.0 with no sums entry refused' refused noentry 9.0.0
check '  current still 9.0.1' eq "$(cur)" 9.0.1
check 'pin back to cached 9.0.0 (good sums)' ok good 9.0.0
check '  current is 9.0.0' eq "$(cur)" 9.0.0

# Simulate a folder cached by an older installer (no marker), not active.
rm "$root/versions/9.0.1/.osminiai-archive-sha256"
echo old > "$root/versions/9.0.1/OLD-CACHE"
check 'unmarked cached 9.0.1 with bad sums refused' refused bad 9.0.1
check '  current still 9.0.0' eq "$(cur)" 9.0.0
check '  cached folder untouched' test -f "$root/versions/9.0.1/OLD-CACHE" -a ! -e "$root/versions/9.0.1/.osminiai-archive-sha256"
check 'unmarked cached 9.0.1 with good sums' ok good 9.0.1
check '  current is 9.0.1' eq "$(cur)" 9.0.1
check '  folder replaced by verified extraction' test ! -e "$root/versions/9.0.1/OLD-CACHE"
check '  marker gained' marker_ok 9.0.1

# Unmarked folder that is the active version.
rm "$root/versions/9.0.1/.osminiai-archive-sha256"
echo old > "$root/versions/9.0.1/OLD-CACHE"
check 'unmarked active 9.0.1 with bad sums refused' refused bad 9.0.1
check '  no marker written' test ! -e "$root/versions/9.0.1/.osminiai-archive-sha256"
check 'unmarked active 9.0.1 with good sums' ok good 9.0.1
check '  current is 9.0.1' eq "$(cur)" 9.0.1
check '  active folder kept' test -f "$root/versions/9.0.1/OLD-CACHE"
check '  marker gained' marker_ok 9.0.1

check 'fresh install 9.0.2 with bad sums refused' refused bad 9.0.2
check '  error message' grep -q 'SHA256 mismatch' "$HOME/last.log"
check '  nothing installed for 9.0.2' test ! -e "$root/versions/9.0.2"
check '  current still 9.0.1' eq "$(cur)" 9.0.1
check 'fresh install 9.0.2 with missing sums refused' refused nosums 9.0.2
check '  nothing installed for 9.0.2' test ! -e "$root/versions/9.0.2"
check 'temp dirs cleaned up' notmp

check 'uninstall' sh -c 'sh "$1" --uninstall >"$HOME/last.log" 2>&1' _ "$installer"
check '  launcher removed' test ! -e "$HOME/.local/bin/osminiai"
check '  install root removed' test ! -e "$root"

rm -rf "$HOME"
echo "failures: $fails"
[ "$fails" = 0 ]
