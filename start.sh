#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$HOME/.bun/bin:$PATH"

if [ ! -f web/dist/index.html ] || [ -n "$(find web/src web/public web/index.html web/package.json -newer web/dist/index.html -print -quit 2>/dev/null)" ]; then
  echo "Building frontend..."
  (cd web && bun run build)
fi

# Cargo rebuilds only what changed.
cargo build --release

exec ./target/release/seeagents
