#!/usr/bin/env bash
# Run the ACME test of crates/rusty-acme against Pebble (the Let's Encrypt project's test server) in Docker, on a developer machine: `bash scripts/pebble-test.sh` (inside WSL or Linux). Port 5002 must be free.
set -euo pipefail
docker rm -f pebble-test pebble-peek >/dev/null 2>&1
docker create --name pebble-peek ghcr.io/letsencrypt/pebble:latest >/dev/null
mkdir -p "$HOME"/pebble-root && docker cp pebble-peek:/test/certs/pebble.minica.pem "$HOME"/pebble-root/pebble.minica.pem
docker rm -f pebble-peek >/dev/null 2>&1
docker run -d --name pebble-test --network host --add-host acme.test:127.0.0.1 -e PEBBLE_VA_NOSLEEP=1 ghcr.io/letsencrypt/pebble:latest -config /test/config/pebble-config.json >/dev/null
sleep 3
cd "$(dirname "${BASH_SOURCE[0]}")/.."
export RUSTY_TEST_ACME_DIRECTORY=https://localhost:14000/dir RUSTY_TEST_ACME_ROOT="$HOME/pebble-root/pebble.minica.pem" RUSTY_TEST_ACME_HOST=acme.test RUSTY_REQUIRE_ACME=1
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/rusty-target}"
cargo test -p rusty-acme --test pebble 2>&1 | grep -E "DEBUG|panicked|test |test result" -A3 | head -30
docker logs pebble-test 2>&1 | tail -4
docker rm -f pebble-test >/dev/null 2>&1
