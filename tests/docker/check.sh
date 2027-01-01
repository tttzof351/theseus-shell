#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."

if (( $# > 1 )) || [[ $# == 1 && ${1:-} != --pull ]]; then
    echo "Usage: $0 [--pull]" >&2
    exit 2
fi

platform=${DOCKER_DEFAULT_PLATFORM:-$(docker version --format '{{.Server.Os}}/{{.Server.Arch}}')}
arch_tag=${platform//\//-}
image=theseus-tests:$arch_tag
rust_version=$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml)
: "${rust_version:?missing rust-version}"

# A local image hit must not contact Docker Hub, even for FROM metadata.
if command -v sha256sum >/dev/null; then
    digest=$(sha256sum tests/docker/Dockerfile)
else
    digest=$(shasum -a 256 tests/docker/Dockerfile)
fi
inputs="${digest%% *}-$rust_version"
label=org.theseus.tests.inputs
cached=$(docker image inspect --format "{{index .Config.Labels \"$label\"}}" "$image" 2>/dev/null || true)
if [[ ${1:-} == --pull || $cached != "$inputs" ]]; then
    echo "Building $image (Rust $rust_version)"
    docker build "$@" --platform "$platform" -t "$image" --label "$label=$inputs" \
        --build-arg "RUST_VERSION=$rust_version" tests/docker
else
    echo "Reusing $image (Rust $rust_version)"
fi

# Keep compiled dependencies tied to the actual toolchain and system libraries.
image_id=$(docker image inspect --format '{{.Id}}' "$image")
cache=theseus-tests-$arch_tag-${image_id:7:12}
echo "Docker cache volume: $cache"

# Extract a fresh snapshot with current mtimes, including files restored by Git.
# Use Docker init to reap orphaned descendants in process-group cancellation tests.
# Serialize users of the same target directory across all Cargo and xterm steps.
mkdir -p target/xterm
COPYFILE_DISABLE=1 tar --no-xattrs --exclude=tests/xterm/node_modules -cf - Cargo.toml Cargo.lock completions src tests |
    docker run --rm --init -i --pull=never --platform "$platform" \
        --mount "type=volume,source=$cache,target=/cache" \
        --mount "type=bind,source=$PWD/target/xterm,target=/work/theseus-shell/target/xterm" \
        -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR=/cache/target -e npm_config_cache=/cache/npm \
        "$image_id" flock -o /cache/check.lock bash -ec '
            tar -xmf -
            test -x /bin/dash
            vim --version >/dev/null
            cargo fmt --check
            cargo clippy --locked --all-targets --all-features -- -D warnings
            cargo test --locked --all-targets --all-features
            cargo test --locked --lib shell::pty::session::tests::ignored_vim_smoke_starts_and_exits -- --ignored --exact
            npm --prefix tests/xterm ci --prefer-offline --ignore-scripts --no-audit --no-fund
            npm --prefix tests/xterm test
        '
