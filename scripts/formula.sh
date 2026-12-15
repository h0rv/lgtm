#!/bin/sh
# Usage: scripts/formula.sh v0.1.0 > ../homebrew-tap/Formula/lgtm.rb
set -eu
version="${1:?usage: formula.sh vX.Y.Z}"
base="https://github.com/h0rv/lgtm/releases/download/$version/lgtm-$version"

sum() { curl -fsSL "$base-$1.tar.gz" | shasum -a 256 | cut -d' ' -f1; }
asset() {
  printf '      url "%s-%s.tar.gz"\n      sha256 "%s"\n' "$base" "$1" "$(sum "$1")"
}

cat <<RUBY
class Lgtm < Formula
  desc "Terminal to-do list for GitHub pull requests"
  homepage "https://github.com/h0rv/lgtm"
  license "MIT"

  on_macos do
    on_arm do
$(asset aarch64-apple-darwin)
    end
    on_intel do
$(asset x86_64-apple-darwin)
    end
  end

  on_linux do
    on_arm do
$(asset aarch64-unknown-linux-gnu)
    end
    on_intel do
$(asset x86_64-unknown-linux-gnu)
    end
  end

  def install
    bin.install "lgtm"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/lgtm --version")
  end
end
RUBY
