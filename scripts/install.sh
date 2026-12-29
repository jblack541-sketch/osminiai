#!/bin/sh
set -eu

die() {
  echo "$*" >&2
  exit 1
}

quote() {
  printf "'%s'" "$(printf %s "$1" | sed "s/'/'\\\\''/g")"
}

remove_path_block() {
  f=$1
  [ -f "$f" ] || return 0
  grep -qx '# >>> OSminiAI >>>' "$f" 2>/dev/null || return 0
  target=$f
  if [ -L "$f" ]; then
    target=$(readlink -f "$f" 2>/dev/null || printf '%s' "$f")
  fi
  dir=$(dirname "$target")
  tmpf=$(mktemp "$dir/.osminiai-uninstall.XXXXXXXX")
  cp -p "$target" "$tmpf"
  if awk '
    /^# >>> OSminiAI >>>$/ { skip=1; next }
    /^# <<< OSminiAI <<<$/ { skip=0; next }
    !skip { print }
  ' "$target" > "$tmpf"; then
    mv "$tmpf" "$target"
  else
    rm -f "$tmpf"
    return 1
  fi
}

main() {
  v=${OSMINIAI_VERSION:-}
  remove=${OSMINIAI_UNINSTALL:-0}
  prefix=${OSMINIAI_PREFIX:-$HOME/.local}
  modify=1
  if [ "${OSMINIAI_NO_PATH:-0}" = 1 ]; then
    modify=0
  fi

  while [ "$#" -gt 0 ]; do
    case "$1" in
      --help|-h)
        echo 'install.sh [--version X.Y.Z] [--prefix DIR] [--no-modify-path] [--uninstall]'
        exit 0
        ;;
      --version)
        [ "$#" -ge 2 ] && [ -n "${2:-}" ] || die 'Missing value for --version (expected X.Y.Z)'
        v=$2
        shift
        ;;
      --version=*)
        v=${1#--version=}
        [ -n "$v" ] || die 'Missing value for --version (expected X.Y.Z)'
        ;;
      --prefix)
        [ "$#" -ge 2 ] && [ -n "${2:-}" ] || die 'Missing value for --prefix (expected absolute directory)'
        prefix=$2
        shift
        ;;
      --prefix=*)
        prefix=${1#--prefix=}
        [ -n "$prefix" ] || die 'Missing value for --prefix (expected absolute directory)'
        ;;
      --no-modify-path)
        modify=0
        ;;
      --uninstall)
        remove=1
        ;;
      *)
        die "Unknown option $1"
        ;;
    esac
    shift
  done

  [ "$(uname -s)" != Darwin ] || die "OSminiAI does not support macOS yet. Use Windows x64, Linux x86_64 or Linux ARM64, or connect a macOS agent to a Windows/Linux OSminiAI host."
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) linux_arch=linux-x86_64 ;;
    Linux-aarch64|Linux-arm64) linux_arch=linux-arm64 ;;
    *) die 'Requires Linux x86_64 or Linux ARM64 (aarch64). The Linux ARM64 build needs Ubuntu 24.04 or newer. macOS is not supported yet.' ;;
  esac
  case "$prefix" in /*) ;; *) die 'Use an absolute prefix' ;; esac

  root=$prefix/share/osminiai
  bin=$prefix/bin
  launcher=$bin/osminiai

  owned() {
    if [ -L "$launcher" ]; then
      ltarget=$(readlink -f "$launcher" 2>/dev/null || :)
      case "$ltarget" in "$root"/*) return 0 ;; esac
      return 1
    fi
    [ -f "$launcher" ] && grep -qx '# OSminiAI managed launcher' "$launcher"
  }

  if [ "$remove" = 1 ]; then
    if owned; then
      rm -f "$launcher"
      latest=
      for backup in "$launcher".backup-[0-9]*; do
        if [ -f "$backup" ] || [ -L "$backup" ]; then latest=$backup; fi
      done
      if [ -n "$latest" ]; then mv "$latest" "$launcher"; fi
    fi
    rm -rf "$root/current" "$root/versions" "$root/staged" "$root/update-state.json" "$root/update.lock"
    rmdir "$root" 2>/dev/null || :
    for f in "$HOME/.profile" "$HOME/.bashrc"; do
      remove_path_block "$f"
    done
    echo 'Uninstalled. Your .osminiai workspaces were left alone.'
    exit 0
  fi

  if [ -z "$v" ]; then
    url=$(curl -fsSLI -o /dev/null -w '%{url_effective}' https://github.com/jblack541-sketch/osminiai/releases/latest || :)
    case "$url" in
      */tag/v*) v=${url##*/v} ;;
      *)
        v=$(curl -fsSL https://api.github.com/repos/jblack541-sketch/osminiai/releases/latest | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v\([^"]*\)".*/\1/p' | head -n 1)
        ;;
    esac
  fi
  v=${v#v}
  echo "$v" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || die 'Could not resolve a valid release version'
  case "$v" in *[!0-9.]*) die 'Invalid version' ;; esac

  base=${OSMINIAI_DOWNLOAD_BASE:-https://github.com/jblack541-sketch/osminiai/releases/download}/v$v
  name=osminiai-v$v-$linux_arch
  asset=$name.tar.gz

  mkdir -p "$root/versions" "$bin"
  tmp=$(mktemp -d "$root/.install.XXXXXXXX")
  trap 'rm -rf "$tmp"' EXIT

  dest=$root/versions/$v
  prev=$(cat "$root/current/.osminiai-version" 2>/dev/null || :)

  # Always fetch the published checksums, even when this version is cached,
  # so a corrupt or tampered release can never be activated from the cache.
  curl -fsSL "$base/SHA256SUMS.txt" -o "$tmp/sums" || die "Could not fetch SHA256SUMS.txt for v$v; refusing to install"
  expected=$(awk -v a="$asset" '
    {
      sub(/\r$/, "")
      f = $2
      sub(/^\*/, "", f)
      sub(/^\.\//, "", f)
      if (f == a) { print tolower($1); exit }
    }
  ' "$tmp/sums")
  [ -n "$expected" ] || die "Missing checksum for $asset in SHA256SUMS.txt"

  # Download the archive, verify it against $expected and extract it to $tmp/$name.
  fetch_verified() {
    curl -fsSL "$base/$asset" -o "$tmp/$asset"
    if command -v sha256sum >/dev/null 2>&1; then
      hash=$(sha256sum < "$tmp/$asset")
    elif command -v shasum >/dev/null 2>&1; then
      hash=$(shasum -a 256 < "$tmp/$asset")
    else
      die 'Neither sha256sum nor shasum is available to verify checksums'
    fi
    actual=$(printf '%s' "${hash%% *}" | tr '[:upper:]' '[:lower:]')
    [ "$actual" = "$expected" ] || die "SHA256 mismatch for $asset; refusing to install"
    tar -xzf "$tmp/$asset" -C "$tmp"
    [ -x "$tmp/$name/osminiai" ] || die 'Missing executable'
    printf '%s\n' "$v" > "$tmp/$name/.osminiai-version"
    printf '%s\n' "$actual" > "$tmp/$name/.osminiai-archive-sha256"
  }

  if [ ! -x "$dest/osminiai" ] || [ ! -f "$dest/.osminiai-version" ]; then
    [ ! -e "$dest" ] || die "Unmanaged directory: $dest"
    fetch_verified
    mv "$tmp/$name" "$dest"
  elif [ -f "$dest/.osminiai-archive-sha256" ]; then
    recorded=$(tr -d '[:space:]' < "$dest/.osminiai-archive-sha256" | tr '[:upper:]' '[:lower:]')
    [ "$recorded" = "$expected" ] || die "Cached OSminiAI $v does not match the published SHA256SUMS.txt; refusing to activate it"
  else
    # Cached by an older installer without a recorded hash: verify a fresh download.
    fetch_verified
    if [ "$prev" = "$v" ]; then
      # Already the active version; keep it and record the verified hash.
      cp "$tmp/$name/.osminiai-archive-sha256" "$dest/.osminiai-archive-sha256"
    else
      mv "$dest" "$tmp/old-cache"
      mv "$tmp/$name" "$dest" || {
        mv "$tmp/old-cache" "$dest"
        die "Could not replace cached $dest"
      }
    fi
  fi

  if [ "$prev" != "$v" ] || [ ! -x "$root/current/osminiai" ]; then
    ln -s "$dest" "$tmp/current" || cp -R "$dest" "$tmp/current"
    if [ -d "$root/current" ] && [ ! -L "$root/current" ]; then
      mv "$root/current" "$tmp/old"
    fi
    mv -Tf "$tmp/current" "$root/current" || {
      [ ! -d "$tmp/old" ] || mv "$tmp/old" "$root/current"
      exit 1
    }
    for d in "$root"/versions/*; do
      if [ -f "$d/.osminiai-version" ] && [ "$d" != "$dest" ] && [ "$d" != "$root/versions/$prev" ]; then
        rm -rf "$d"
      fi
    done
  fi

  if ! owned && { [ -e "$launcher" ] || [ -L "$launcher" ]; }; then
    backup=$launcher.backup-$(date +%s)-$$
    mv "$launcher" "$backup"
    echo "Backed up existing launcher to $backup"
  fi

  cat > "$tmp/launcher" <<EOF
#!/bin/sh
# OSminiAI managed launcher
root=$(quote "$root")
cur="\$root/current/osminiai"
rc=127
if [ -x "\$cur" ]; then
  "\$cur" "\$@"
  rc=\$?
  if [ "\$rc" -ne 126 ] && [ "\$rc" -ne 127 ]; then
    exit "\$rc"
  fi
  if OSMINIAI_NO_UPDATE=1 "\$cur" --version >/dev/null 2>&1; then
    exit "\$rc"
  fi
elif [ -e "\$cur" ]; then
  rc=126
fi
cur_ver=\$(tr -d '[:space:]' < "\$root/current/.osminiai-version" 2>/dev/null || :)
cur_dir=\$(readlink -f "\$root/current" 2>/dev/null || :)
best=\$(
  for d in "\$root"/versions/*; do
    [ -d "\$d" ] || continue
    [ -x "\$d/osminiai" ] || continue
    v=\${d##*/}
    [ -n "\$cur_ver" ] && [ "\$v" = "\$cur_ver" ] && continue
    if [ -n "\$cur_dir" ]; then
      ddir=\$(readlink -f "\$d" 2>/dev/null || printf '%s' "\$d")
      [ "\$ddir" = "\$cur_dir" ] && continue
    fi
    printf '%s\n' "\$v"
  done | sort -t. -k1,1nr -k2,2nr -k3,3nr | head -n 1
)
if [ -n "\$best" ] && [ -x "\$root/versions/\$best/osminiai" ]; then
  echo "OSminiAI: current binary failed to execute; falling back to \$best. Run 'osminiai update --rollback' to restore it." >&2
  exec "\$root/versions/\$best/osminiai" "\$@"
fi
echo "OSminiAI: cannot execute \$cur and no fallback version is available." >&2
exit "\$rc"
EOF
  chmod +x "$tmp/launcher"
  mv -Tf "$tmp/launcher" "$launcher"

  case ":$PATH:" in
    *:"$bin":*) ;;
    *)
      if [ "$modify" = 1 ]; then
        for f in "$HOME/.profile" "$HOME/.bashrc"; do
          [ "$f" = "$HOME/.profile" ] || [ -f "$f" ] || continue
          grep -qx '# >>> OSminiAI >>>' "$f" 2>/dev/null || printf '\n# >>> OSminiAI >>>\ncase ":$PATH:" in *:%s:*) ;; *) export PATH=%s:"$PATH";; esac\n# <<< OSminiAI <<<\n' "$(quote "$bin")" "$(quote "$bin")" >> "$f"
        done
        echo 'Open a new terminal.'
      else
        echo "Add $bin to PATH."
      fi
      ;;
  esac

  echo "Installed OSminiAI $v
osminiai --version
osminiai guide
osminiai connect --list
osminiai connect --all
Enable automatic updates: osminiai update --auto on
Uninstall: curl -fsSL https://osminiai.org/install.sh | sh -s -- --uninstall"
}

main "$@"
