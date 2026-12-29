#!/bin/bash
# Build in Debian 12: same glibc as DSM 7.2.
set -e; cd "$(dirname "$0")"
docker run --rm --memory 6g -u "$(id -u):$(id -g)" -e CARGO_HOME=/w/.cargo -v "$PWD:/w" -w /w rust:1-bookworm sh -ec "${1:-cargo test -q && cargo build -q --release}"
