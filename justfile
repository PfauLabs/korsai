# Show the recipes
default:
    @just --list

# Everything CI checks: formatting, clippy, the tests, and korsai checking itself
check: fmt clippy test dogfood

# Formatting matches rustfmt
fmt:
    cargo fmt --check

# Clippy with the lints of Cargo.toml, warnings denied
clippy:
    cargo clippy --all-targets --locked -- -D warnings

# Unit and fixture tests
test:
    cargo test --locked

# korsai built from this checkout checks this checkout with every rule
dogfood:
    cargo build --release --locked --bins
    ./target/release/korsai check .
