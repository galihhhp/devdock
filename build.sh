#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

log=$(mktemp)
trap 'rm -f "$log"' EXIT

if ! cargo fmt --check >/dev/null 2>&1; then
  echo "build.sh: formatting differs, run: cargo fmt" >&2
  cargo fmt --check 2>&1 | grep '^Diff in' | sed 's/ at line.*//' | sort -u >&2
  exit 1
fi

cargo check --all-targets --message-format short 2>&1 | tee "$log" >/dev/null

if grep -q 'warning:' "$log"; then
  echo "build.sh: warnings present, not building" >&2
  grep 'warning:' "$log" >&2
  exit 1
fi

clippy_log=$(mktemp)
if ! cargo clippy --all-targets -- -D warnings 2>&1 | tee "$clippy_log" | grep -q .; then
  :
fi
if grep -qE '^(error|warning)' "$clippy_log"; then
  echo "build.sh: clippy is unhappy, fix before building" >&2
  grep -E '^(error|warning)' -A 4 "$clippy_log" >&2
  rm -f "$clippy_log"
  exit 1
fi
rm -f "$clippy_log"

cargo build --release

sources=(src Cargo.toml Cargo.lock build.rs rust-toolchain.toml .cargo)

found=0
failed=0

while IFS= read -r bin; do
  [ -n "$bin" ] || continue
  found=1
  newer=$(find "${sources[@]}" -newer "$bin" -print -quit 2>/dev/null || true)
  if [ -z "$newer" ]; then
    echo "ok: $bin is current"
    continue
  fi
  if install -m 755 target/release/devdock "$bin" 2>/dev/null; then
    echo "installed: $bin"
  elif cargo install --path . --root "$(dirname "$(dirname "$bin")")" --force >/dev/null 2>&1; then
    echo "installed with cargo: $bin"
  else
    echo "cannot install $bin" >&2
    failed=1
  fi
done < <(which -a devdock 2>/dev/null || true)

if [ "$found" = 0 ]; then
  echo "note: devdock is not on PATH; target/release/devdock is ready"
fi

[ "$failed" = 0 ] || exit 2
