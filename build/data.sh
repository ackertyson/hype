#!/usr/bin/env bash
# Generate a language's glyph data for `hype --svg --text --lang <lang>`:
# build/data/noto-<lang>.bin. Further arguments go to build/noto.py
# (--fixture).
#
#   build/data.sh ja
#   build/data.sh zh
#   cargo run --features svg -- logo.png --svg --text=book.txt --lang ja
#
# Runs in build/.venv (made with python3) with the hash-pinned fontTools,
# installed on every run so a changed pin takes effect (a no-op otherwise).
set -euo pipefail

if [ $# -lt 1 ]; then
  echo "Usage: $0 <ja|zh> [--fixture]" >&2
  exit 1
fi

cd "$(dirname "$0")/.."
[ -x build/.venv/bin/python ] || python3 -m venv build/.venv
build/.venv/bin/python -m pip install --quiet --disable-pip-version-check --require-hashes --no-deps -r build/requirements.txt

build/.venv/bin/python -I build/noto.py "$@"

# hype built from this checkout (--features svg) finds the file here.
if [[ " $* " != *" --fixture "* ]]; then
  share="${CARGO_HOME:-$HOME/.cargo}/share/hype"
  echo
  echo "hype built from this checkout finds it here. To keep it for a cargo install"
  echo "that outlives the checkout: mkdir -p \"$share\" && cp build/data/noto-$1.bin \"$share/\""
fi
