#!/usr/bin/env bash
# Builds a program importing every stdlib module with `--link static`, which
# rejects any `extern` block anywhere in the program (PACO-E0804): a passing
# build proves no stdlib module forces dynamic linking on a program that imports
# it (RFC 0015, standard library scope).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --manifest-path "$root/compiler/Cargo.toml" -p paco-driver --no-default-features

modules="$(find "$root/stdlib" -maxdepth 1 -name '*.paco' -printf '%f\n' | sed 's/\.paco$//' | LC_ALL=C sort)"

dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
{
  while IFS= read -r module; do
    [ -n "$module" ] && echo "use stdlib::$module;"
  done <<< "$modules"
  echo
  echo 'fn main() {'
  echo '    print("ok")'
  echo '}'
} > "$dir/main.paco"

PACO_STD="$root/stdlib" "$root/compiler/target/debug/paco" build --link static "$dir/main.paco"
[ "$("$dir/main")" = "ok" ]
echo "check_static_link: clean ($(echo "$modules" | grep -c .) stdlib modules)"
