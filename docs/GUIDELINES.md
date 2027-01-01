# Development guidelines

Run commands from the repository root. Requires Linux/macOS, Docker, Rust from
[Cargo.toml](../Cargo.toml) (`rust-version`), Vim, curl, GNU Wget and Node.js 22+ for xterm.js.
On macOS, install GNU Wget with `brew install wget`.

## Required checks

Before pushing code, tests or dependency changes, and before every release,
run the host checks below **and** [Docker with xterm.js](#docker-with-xtermjs).
Both must pass on the final changes. Report failures or skipped checks.
For documentation-only changes, verify links and commands.

### Host checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
```

Use `cargo fmt` to fix formatting. Fix warnings and failing tests rather than
weakening checks or timeouts.

### Docker with xterm.js

Start Docker and run the [check script](../tests/docker/check.sh) from the repository root.

```sh
./tests/docker/check.sh
```

The script builds the [Ubuntu 24.04 image](../tests/docker/Dockerfile) and runs
fmt, Clippy, the full Rust suite (including Linux PTY performance tests), Vim
and xterm.js inside it. Each run records fresh PTY traces in `target/xterm/run-*`.
Replaying old traces or running xterm.js only on the host leaves this check incomplete.

Docker uses the host architecture by default. On Apple Silicon, use
`DOCKER_DEFAULT_PLATFORM=linux/amd64 ./tests/docker/check.sh` to match Ubuntu CI.
Emulation can slow timing-sensitive tests.

### Host terminal checks

Also run on the host for input/output, rendering, streaming or PTY changes,
and before releases.

```sh
# Install once, and again after package-lock.json changes
npm --prefix tests/xterm ci --ignore-scripts --no-audit --no-fund
npm --prefix tests/xterm test

# Additional Vim smoke test
vim --version
cargo test --locked --lib shell::pty::session::tests::ignored_vim_smoke_starts_and_exits -- --ignored --exact
```

The ignored `fixture_child` is launched by parent PTY tests; do not run it alone
or use a blanket `cargo test -- --ignored`.

Shell tests also exercise `bash` from `PATH`, so Bash 5 can be checked alongside
the system Bash 3.2 on macOS.

See [the xterm.js guide](../tests/xterm/README.md) for replay, coverage and known limits.

## Focused tests

```sh
cargo test --locked --lib
cargo test --locked --lib application::managed_ui_tests
cargo test --locked --test application_pty
cargo test --locked --test application_pty streaming::
cargo test --locked --test application_pty performance::  # Linux only
cargo test --locked --all-targets --all-features -- --list
```

Filter by test name and add `-- --nocapture` for diagnostics. Run
`cargo test --locked --doc` when changing executable Rustdoc examples.
Add regression coverage at the relevant layer.

## Releases

1. Bump `[package].version` in [Cargo.toml](../Cargo.toml).
   `rust-version` is the compiler requirement, not the application version.
2. Synchronize the lock file, run [all required checks](#required-checks) and build.

```sh
cargo update --workspace  # Add --offline if registry data is cached
git diff -- Cargo.toml Cargo.lock
# Run host checks, host terminal checks and ./tests/docker/check.sh
cargo build --locked --release
git diff --check
```

For a version-only bump, dependency versions should stay unchanged. Avoid a broad
`cargo update` or deleting Cargo.lock. Commit Cargo.toml and Cargo.lock together.

3. Merge/push the version change to `master` to start the
   [Release workflow](../.github/workflows/release.yml). It publishes `vX.Y.Z` with
   Linux/macOS archives for amd64/arm64 and checksums. Manual launch:
   **GitHub Actions → Release → Run workflow**. Existing releases are skipped.
4. Verify the release tag, build commit, archives and checksums; smoke-test a binary.

Release does not wait for the [Tests workflow](../.github/workflows/tests.yml), so
complete verification before merging/pushing. A missing tag is created from the
default branch's head at publication time; keep it stable and verify the tag's commit.
