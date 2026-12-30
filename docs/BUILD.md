# Build from source

Use Linux or macOS with Cargo and a Rust toolchain that meets the
`rust-version` requirement in [Cargo.toml](../Cargo.toml). Run these commands
from the repository root.

## Build and run locally

```sh
cargo build --locked --workspace
cargo run --locked --bin theseus
```

To build just the shell, run `cargo build --locked --bin theseus`.
The project has one binary, [theseus](../src/main.rs). It includes the
[terminal renderer](../src/terminal_renderer/) for screen layout and diff rendering.

## Release build

```sh
cargo build --locked --workspace --release
```

The optimized binary is at `target/release/theseus`.

## Tests and releases

See the [development guidelines](GUIDELINES.md) for formatting, Clippy,
tests, lock file updates and releases. The [xterm.js guide](../tests/xterm/README.md)
covers PTY recordings, replay and failure artifacts.
