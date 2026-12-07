#!/usr/bin/env bash
# Local release preflight only. Actual publication is performed by the
# manually dispatched GitHub Actions workflow after release-public approval.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

for tool in cargo git; do
  command -v "$tool" >/dev/null 2>&1 || {
    printf '[release-preflight] missing required tool: %s\n' "$tool" >&2
    exit 1
  }
done

if [ -n "$(git status --porcelain)" ]; then
  printf '[release-preflight] working tree must be clean\n' >&2
  exit 1
fi

printf '[release-preflight] commit: %s\n' "$(git rev-parse HEAD)"
printf '[release-preflight] checking workspace formatting\n'
cargo fmt --all -- --check

printf '[release-preflight] checking SDK package file lists\n'
cargo package -p artifact-contract --list
cargo package -p cognivance-artifact-client --list

printf '[release-preflight] checking contract crate publishability (dry-run only)\n'
cargo publish -p artifact-contract --dry-run --locked

printf '[release-preflight] checking SDK consumer build with all TLS features\n'
cargo check -p cognivance-artifact-client --all-features --locked

printf '[release-preflight] complete; no crate, image, tag, or GitHub Release was published\n'
