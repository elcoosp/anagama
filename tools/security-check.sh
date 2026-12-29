#!/usr/bin/env bash
# Local security regression run: adversarial corpus + deterministic fuzz tests.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo test -p anagama-host --test security
cargo test -p anagama-npm --test security
cargo test -p anagama-driver --test security
cargo test -p anagama-syntax --lib fuzz
cargo test -p anagama-interp --lib fuzz
