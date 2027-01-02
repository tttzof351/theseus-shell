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

See [Recording the demos](DEMOS.md#record-demos) to check or regenerate the GIFs.

## Workspace boundaries

Resolve the [workspace](../src/workspace.rs) once at session startup. Pass
its paths to storage, tools and workers. Keep a workspace lease for the
lifetime of any work that can outlive the session. Only an explicit switch
can update `active-workspace`. Never derive a workspace from the working
directory or change the process environment to select one.

Use the same initializers and migrations for `default` and named workspaces.
Resolve `$WORKSPACE` on runtime copies so the saved config stays portable.
Exercise both layouts, concurrent tabs, cancelled switches and read-only
exports in an isolated HOME. See the [PTY scenarios](../tests/application_pty/streaming/workspaces.rs).

## Required checks

Run the applicable checks on the final changes before pushing. Report any
failures or skipped checks.

| Change | Checks |
| --- | --- |
| Documentation only | Verify links and commands |
| Code, tests or dependencies | [Host](#host-checks) and [Docker with xterm.js](#docker-with-xtermjs) |
| Input/output, rendering, streaming, PTY or a release | Host, Docker and [host terminal checks](#host-terminal-checks) |

The [Tests workflow](../.github/workflows/tests.yml) runs only on manual
request. Open **GitHub Actions → Tests → Run workflow** and select a branch
to run Rust and xterm.js checks on Linux and macOS. Pushes, pull requests
and version changes never start this workflow automatically.

CI sets `CARGO_PROFILE_TEST_OPT_LEVEL=1` and `RUST_TEST_THREADS=2` to reduce
CPU contention during PTY timing checks. Debug assertions and latency limits
stay enabled. The Rust suite records PTY sessions in `THESEUS_XTERM_TRACE_DIR`.
The [xterm.js checks](../tests/xterm/README.md) replay those same sessions.

### Terminal input and resource use

- Keep reads nonblocking. Wait for OS readiness or the next UI deadline.
  Never block the UI on an unbounded read, retry `WouldBlock` in a tight loop,
  or add a fixed sleep that delays input. Limit zero-timeout probes to bounded batches.
- Check readiness flags before reading. Handle errors, hangup and EOF explicitly.
  On macOS, `poll` can immediately return `POLLNVAL` for `/dev/tty`.
  Use `select` there. A positive event count alone does not mean input is ready.
- Reproduce regressions in a real PTY before fixing them. Run the
  [process tests](../tests/application_pty/performance.rs) on both macOS and Linux.
  Docker covers Linux. xterm.js checks screen output and cannot detect CPU spin.
- Check idle CPU and input wakeup at startup, during a shell `read`, after large
  output and while waiting for a provider. Keep CPU within the platform budget
  (about 3% of one core). RSS growth after 2 MB of output or 100,000 short lines
  must stay below 50 MiB. The [renderer test](../tests/renderer_memory.rs)
  separately limits retained heap to 32 MiB for 2 MB of output. Neither measures peak usage.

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

Every run uses a fresh copy of the working tree, runs fmt, Clippy, the full
Rust suite including Linux PTY performance tests, Vim and xterm.js, and
records new PTY traces in `target/xterm/run-*`.

The script reuses the local image for the selected platform when the
[Dockerfile](../tests/docker/Dockerfile) and `rust-version` match.
Use `./tests/docker/check.sh --pull` to refresh Ubuntu and Node explicitly.
Cargo downloads, Linux build artifacts and npm packages persist in a Docker
volume per image. The first run needs network access and several GiB of disk.
List caches with `docker volume ls --filter name=theseus-tests-`.
To reclaim space, run `docker volume rm NAME` with the printed name of an
unused volume.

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

#### macOS Terminal.app

When changing terminal colors or shell shutdown, run the [Terminal.app
smoke test](DEVS.md) from a logged-in macOS desktop. The guide covers
Automation permissions, expected output and failure messages.

```sh
cargo test --locked --test terminal_app -- --ignored --nocapture
```

## Focused tests

```sh
cargo test --locked --lib
cargo test --locked --lib application::managed_ui_tests
cargo test --locked --test application_pty
cargo test --locked --test application_pty streaming::
cargo test --locked --lib common::terminal_input::performance_tests
cargo test --locked --test application_pty performance:: -- --nocapture --test-threads=1
cargo test --locked --test renderer_memory -- --nocapture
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
