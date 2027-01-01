git init -q -b main
git add Cargo.toml src
git -c user.name=Alex -c user.email=alex@example.invalid commit -qm "Initialize demo"
git branch feature/login
cargo test --offline --no-run --quiet
