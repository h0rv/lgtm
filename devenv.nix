{ pkgs, ... }:

{
  languages.rust = {
    enable = true;
    channel = "stable";
    components = [ "rustc" "cargo" "clippy" "rustfmt" "rust-analyzer" ];
  };

  packages = [ pkgs.cargo-deny pkgs.tmux pkgs.aha ];

  scripts.check.exec = ''
    set -e
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test
    cargo deny check
    RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
  '';

  scripts.shot.exec = ''
    exec "$DEVENV_ROOT/scripts/shot.sh" "$@"
  '';

  enterTest = "check";
}
