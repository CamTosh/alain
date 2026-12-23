#!/usr/bin/env bash
# Cold full semantic-history calibration for `alain when --all`.
#
# Usage: bench/semantic_history_calibration.sh REPO QUERY [OUT_DIR]
#
# REPO must already have a format-3 .alain/history.bin and must not have a
# semantic cache (.alain/semantics.json), so this is a real cold pass over every
# history commit. The script writes JSON, progress and OS time output only to
# OUT_DIR, outside the repository, by default /tmp/alain-semantic-calibration.
# The query and repository path are arguments and are never written to the
# repository. Add --no-progress to the command below for a quiet stderr; the
# progress output is rate-limited and does not change stdout.
set -euo pipefail

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
  echo "usage: $0 REPO QUERY [OUT_DIR]" >&2
  exit 2
fi

repo=$(cd "$1" && pwd)
query=$2
out=${3:-/tmp/alain-semantic-calibration}
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
bin="$here/../target/release/alain"

if [ ! -x "$bin" ]; then
  echo "build the release binary first: cargo build --release -p alain" >&2
  exit 1
fi
if [ ! -f "$repo/.alain/history.bin" ]; then
  echo "build the history index first: alain history index --repo $repo" >&2
  exit 1
fi
if [ -e "$repo/.alain/semantics.json" ]; then
  echo "move $repo/.alain/semantics.json aside first: this is a cold-run measurement" >&2
  exit 1
fi

mkdir -p "$out"

if [ "$(uname -s)" = "Darwin" ]; then
  /usr/bin/time -l -o "$out/when-all.time" \
    "$bin" --threads 10 when "$query" --all --limit 0 --format json \
    --repo "$repo" > "$out/when-all.json" 2> "$out/when-all.progress"
else
  /usr/bin/time -v -o "$out/when-all.time" \
    "$bin" --threads 10 when "$query" --all --limit 0 --format json \
    --repo "$repo" > "$out/when-all.json" 2> "$out/when-all.progress"
fi

if [ "$(uname -s)" = "Darwin" ]; then
  stat -f 'semantics.json bytes: %z' "$repo/.alain/semantics.json"
  stat -f 'history.bin bytes: %z' "$repo/.alain/history.bin"
else
  stat -c 'semantics.json bytes: %s' "$repo/.alain/semantics.json"
  stat -c 'history.bin bytes: %s' "$repo/.alain/history.bin"
fi
echo "wrote $out/when-all.json, $out/when-all.time and $out/when-all.progress"
