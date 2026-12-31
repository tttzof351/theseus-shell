#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."

image=theseus-tests:local
rust_version=$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml)
docker build -t "$image" --build-arg "RUST_VERSION=${rust_version:?missing rust-version}" tests/docker

# Include local edits while isolating Linux build output and npm ci from the host.
mkdir -p target/xterm
COPYFILE_DISABLE=1 tar --no-xattrs --exclude=tests/xterm/node_modules -cf - Cargo.toml Cargo.lock completions src tests |
    docker run --rm -i \
        --mount "type=bind,source=$PWD/target/xterm,target=/work/theseus-shell/target/xterm" \
        "$image" bash -ec '
            tar -xf -
            test -x /bin/dash
            vim --version >/dev/null
            cargo fmt --check
            cargo clippy --locked --all-targets --all-features -- -D warnings
            cargo test --locked --all-targets --all-features
            cargo test --locked --lib shell::pty::session::tests::ignored_vim_smoke_starts_and_exits -- --ignored --exact
            npm --prefix tests/xterm ci --ignore-scripts --no-audit --no-fund
            npm --prefix tests/xterm test
        '
