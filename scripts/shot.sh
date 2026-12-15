#!/usr/bin/env bash
# Usage: shot OUT.png [KEY...]   KEY is literal text, :Name for a tmux key name (:Enter :Tab), or +SECONDS to wait.
# Renders lgtm in a detached tmux session of fixed size (SHOT_SIZE, default 140x40), then
# screenshots it with headless Chrome. SHOT_WAIT is the wait before keys, SHOT_AFTER after them. Needs Google Chrome in /Applications (macOS only).
set -euo pipefail

out=${1:?usage: shot OUT.png [KEY...]}
shift
bin=${LGTM_BIN:-${CARGO_TARGET_DIR:-$HOME/.cargo-target}/release/lgtm}
size=${SHOT_SIZE:-140x40}
cols=${size%x*}
rows=${size#*x}
chrome="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
session="lgtm-shot-$$"
work=$(mktemp -d)
trap 'tmux kill-session -t "$session" 2>/dev/null || true; rm -rf "$work"' EXIT

tmux new-session -d -s "$session" -x "$cols" -y "$rows" "TERM=xterm-256color $bin"
sleep "${SHOT_WAIT:-1.5}"
for key in "$@"; do
  case $key in
    :*) tmux send-keys -t "$session" "${key#:}" ;;
    +*) sleep "${key#+}" ;;
    *) tmux send-keys -t "$session" -l "$key" ;;
  esac
  sleep 0.3
done
sleep "${SHOT_AFTER:-0.3}"

tmux capture-pane -t "$session" -e -p > "$work/screen.ansi"
aha --black --no-header < "$work/screen.ansi" > "$work/body.html"
{
  printf '<!doctype html><meta charset="utf-8"><style>body{margin:12px;background:#262a33;color:#c8ccd4;'
  printf 'font:14px/1.35 "JetBrains Mono",Menlo,monospace}pre{margin:0;font:inherit}</style><pre>'
  cat "$work/body.html"
  printf '</pre>'
} > "$work/shot.html"

"$chrome" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
  --window-size="$(( cols * 9 + 30 )),$(( rows * 19 + 30 ))" \
  --screenshot="$work/shot.png" "file://$work/shot.html" >/dev/null 2>&1
mv "$work/shot.png" "$out"
echo "$out (${cols}x${rows})"
