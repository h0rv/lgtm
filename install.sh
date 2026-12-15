#!/bin/sh
# curl -fsSL https://raw.githubusercontent.com/h0rv/lgtm/main/install.sh | sh
# LGTM_VERSION picks a release (default: latest), LGTM_DIR the install folder (default: ~/.local/bin).
set -eu

repo="h0rv/lgtm"
dir="${LGTM_DIR:-$HOME/.local/bin}"

case "$(uname -s)" in
  Darwin) os="apple-darwin" ;;
  Linux) os="unknown-linux-gnu" ;;
  *) echo "lgtm: no binary for $(uname -s); try: cargo install --git https://github.com/$repo" >&2; exit 1 ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch="x86_64" ;;
  arm64 | aarch64) arch="aarch64" ;;
  *) echo "lgtm: no binary for $(uname -m)" >&2; exit 1 ;;
esac

version="${LGTM_VERSION:-}"
if [ -z "$version" ]; then
  version=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/$repo/releases/latest")
  version="${version##*/}"
fi

url="https://github.com/$repo/releases/download/$version/lgtm-$version-$arch-$os.tar.gz"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
echo "lgtm: downloading $version for $arch-$os"
curl -fsSL "$url" | tar -xz -C "$tmp"
mkdir -p "$dir"
mv "$tmp/lgtm" "$dir/lgtm"
chmod +x "$dir/lgtm"
echo "lgtm: installed to $dir/lgtm"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "lgtm: add $dir to your PATH" ;;
esac
