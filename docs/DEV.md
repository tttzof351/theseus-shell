# Development

Run commands from the repository root on Linux or macOS.

## Build and run

Install Cargo and a Rust toolchain that meets `rust-version` in [Cargo.toml](../Cargo.toml).

```sh
cargo build --locked --workspace
cargo run --locked --bin theseus
```

To build only the [theseus binary](../src/main.rs) and its embedded
[terminal renderer](../src/terminal_renderer/), run `cargo build --locked --bin theseus`.

The release build produces an optimized binary at `target/release/theseus`.

```sh
cargo build --locked --workspace --release
```

See [Recording the README demos](DEMOS.md) to check or regenerate the GIFs.

## Required checks

Run the applicable checks on the final changes before pushing. Report any
failures or skipped checks.

| Change | Checks |
| --- | --- |
| Documentation only | Verify links and commands |
| Code, tests or dependencies | [Host](#host-checks) and [Docker with xterm.js](#docker-with-xtermjs) |
| Input/output, rendering, streaming, PTY or a release | Host, Docker and [host terminal checks](#host-terminal-checks) |

### Host checks

Install rustfmt, Clippy, Vim, curl and GNU Wget (`brew install wget` on macOS).
Linux tests also use `/bin/dash`. Shell tests exercise `bash` from `PATH`, so
macOS can test Bash 5 alongside the system Bash 3.2.

```sh
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
```

Use `cargo fmt` to fix formatting. Fix warnings and test failures without
weakening assertions or increasing timeouts.

### Docker with xterm.js

Start Docker and run the [check script](../tests/docker/check.sh).

```sh
./tests/docker/check.sh
```

The [Ubuntu 24.04 image](../tests/docker/Dockerfile) runs fmt, Clippy, the full
Rust suite including Linux PTY performance tests, Vim and xterm.js. Each run
must record fresh PTY traces in `target/xterm/run-*`.

Docker uses the host architecture by default. On Apple Silicon, use
`DOCKER_DEFAULT_PLATFORM=linux/amd64 ./tests/docker/check.sh` to match Ubuntu CI.
Emulation can slow timing-sensitive tests.

### Host terminal checks

Use Node.js 22+ and npm for xterm.js.

```sh
# Install once and after changes to tests/xterm/package-lock.json
npm --prefix tests/xterm ci --ignore-scripts --no-audit --no-fund
npm --prefix tests/xterm test

# Additional Vim smoke test
vim --version
cargo test --locked --lib shell::pty::session::tests::ignored_vim_smoke_starts_and_exits -- --ignored --exact
```

Parent PTY tests launch the ignored `fixture_child`. Avoid running it alone
or using a blanket `cargo test -- --ignored`. See the [xterm.js guide](../tests/xterm/README.md)
for replay, failure artifacts, coverage and known limits.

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

1. Bump `[package].version` in [Cargo.toml](../Cargo.toml). Leave `rust-version`
   unchanged for a version-only release.
2. Synchronize [Cargo.lock](../Cargo.lock) and check that dependency versions
   stayed unchanged. Add `--offline` if registry data is cached.

   ```sh
   cargo update --workspace
   git diff -- Cargo.toml Cargo.lock
   ```

3. Run [all required checks](#required-checks), build the [optimized binary](#build-and-run)
   and run `git diff --check`. Commit `Cargo.toml` and `Cargo.lock` together.
4. Push or merge the version change to `master`. The [Release workflow](../.github/workflows/release.yml)
   runs independently of [Tests](../.github/workflows/tests.yml). To trigger it
   manually, use **GitHub Actions → Release → Run workflow**. Existing releases are skipped.
5. Verify that tag `vX.Y.Z` points to the build commit. Keep the default branch
   stable until publication because GitHub creates missing tags from its head.
   Check the Linux and macOS archives for amd64 and arm64, verify their checksums
   and smoke-test a binary.
