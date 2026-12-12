#!/usr/bin/env bash
set -euo pipefail

REPO=${DEVDOCK_REPO:-galihhhp/devdock}
BIN_DIR=${DEVDOCK_BIN_DIR:-$HOME/.local/bin}
DRY=0

for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY=1 ;;
    -h | --help)
      cat <<'EOF'
install.sh                 download the latest devdock for this machine
  --dry-run                print the resolved target and URL only

env:
  DEVDOCK_BIN_DIR          where to install (default ~/.local/bin)
  DEVDOCK_REPO             owner/name to pull from
EOF
      exit 0
      ;;
  esac
done

os=$(uname -s)
arch=$(uname -m)

case "$os-$arch" in
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  Linux-x86_64) target=x86_64-unknown-linux-gnu ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-gnu ;;
  *)
    echo "install.sh: no prebuilt binary for $os $arch" >&2
    echo "build from source instead: cargo install --path ." >&2
    exit 1
    ;;
esac

api="https://api.github.com/repos/$REPO/releases/latest"

if [ "$DRY" = 1 ]; then
  echo "target: $target"
  echo "lookup: $api"
  echo "install to: $BIN_DIR/devdock"
  exit 0
fi

url=$(curl -fsSL "$api" |
  grep -o '"browser_download_url": *"[^"]*"' |
  grep -- "-$target\"" |
  head -1 |
  sed 's/.*"\(https[^"]*\)"/\1/')

if [ -z "$url" ]; then
  echo "install.sh: no $target asset in the latest release of $REPO" >&2
  echo "releases: https://github.com/$REPO/releases" >&2
  exit 1
fi

mkdir -p "$BIN_DIR"
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

echo "downloading $url"
curl -fsSL "$url" -o "$tmp"
install -m 755 "$tmp" "$BIN_DIR/devdock"

echo "installed $BIN_DIR/devdock"
"$BIN_DIR/devdock" version

case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *)
    echo
    echo "$BIN_DIR is not on your PATH. Add it:"
    echo "  echo 'export PATH=\"\$HOME/.local/bin:\$PATH\"' >> ~/.zshrc"
    ;;
esac

echo
echo "next: devdock init && devdock"
