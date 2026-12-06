#!/usr/bin/env bash
# Drives the interactive browser in a real terminal (tmux) and reads the screen.
#
# Unit tests cover the interface's logic and drawing. This covers what they
# cannot: switching the terminal to raw mode, reading keys, and putting
# everything back afterwards.
# Usage: ci/tui.sh path/to/sizehound directory
set -euo pipefail

sizehound=$(realpath "$1")
directory=$(realpath "$2")
tmux=(tmux -u -L "sizehound-$$")
trap '"${tmux[@]}" kill-server 2>/dev/null || true' EXIT

expect() {
    local screen
    for _ in $(seq 200); do
        screen=$("${tmux[@]}" capture-pane -p)
        if [[ $screen == *"$1"* ]]; then
            echo "saw: $1"
            return
        fi
        sleep 0.1
    done
    echo "never saw: $1. The screen was:" >&2
    echo "$screen" >&2
    exit 1
}
press() { "${tmux[@]}" send-keys "$@"; }

"${tmux[@]}" new-session -d -x 140 -y 40 sh
press "echo before; '$sizehound' '$directory'; echo status=\$?" Enter

expect "directory walk"
expect "q quit"
press "/"
expect "go to folder"
press -l "cargo.toml"
expect "matches,"
press Escape
expect "q quit"
press "?"
expect "never changes or deletes"
press "x"
expect "q quit"
press "q"
expect "status=0"
expect "before" # the normal screen is back, with its contents
