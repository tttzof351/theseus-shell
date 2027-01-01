git init -q
git add src/lib.rs

# Prime the private cache with a newer release, keeping the demo lock intact.
mkdir -p "$HOME/fetch/src"
cp Cargo.toml "$HOME/fetch/"
cp src/lib.rs "$HOME/fetch/src/"
cargo fetch --manifest-path "$HOME/fetch/Cargo.toml" --quiet
