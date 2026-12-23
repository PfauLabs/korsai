#!/usr/bin/env bash
# Runs the executables of a `-binstall` archive the way cargo-binstall leaves them: in a
# `bin` with other programs, here also a rustc and a `lib` that are not korsai's. Checks that
#   korsai check       names `korsai setup` while the toolchain is missing
#   korsai setup       installs it into an empty RUSTUP_HOME and leaves the default toolchain
#   korsai check       reports no findings in tests/fixtures/clean
#   cargo korsai       runs the same korsai
#   korsai fix         leaves alone what only another platform's code uses
#
#   .github/scripts/smoke-binstall.sh <archive>
#
# Needs rustup; downloads the pinned nightly (about 100 MB).
set -euo pipefail

archive="${1:?usage: smoke-binstall.sh <archive>}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

mkdir -p "$tmp/home/bin" "$tmp/home/lib" "$tmp/unpacked"
case "$archive" in
  *.zip) 7z x -bd -o"$tmp/unpacked" "$archive" >/dev/null ;;
  *) tar -xzf "$archive" -C "$tmp/unpacked" ;;
esac
cp "$tmp"/unpacked/*/*korsai* "$tmp/home/bin/"
touch "$tmp/home/bin/rustc" "$tmp/home/bin/rustc.exe"
cp -R "$root/tests/fixtures/clean" "$tmp/fixture"

rustup="$(command -v rustup)"
mkdir -p "$tmp/rustup-bin" "$tmp/rustup-home"
cp "$rustup" "$tmp/rustup-bin/"
export PATH="$tmp/home/bin:$tmp/rustup-bin:/usr/bin:/bin"
export RUSTUP_HOME="$tmp/rustup-home"
if command -v cygpath >/dev/null 2>&1; then
  PATH="$PATH:/c/Windows/System32:/c/Windows"
  RUSTUP_HOME="$(cygpath -w "$RUSTUP_HOME")"
fi
unset RUSTUP_TOOLCHAIN LD_LIBRARY_PATH DYLD_FALLBACK_LIBRARY_PATH

cd "$tmp/fixture"
if korsai check > "$tmp/before" 2>&1; then
  echo "korsai check passed without a toolchain" >&2
  exit 1
fi
grep "korsai setup" "$tmp/before"

# None on most machines, but some rustup packages come with one (GitHub's macOS runners).
default="$(rustup default 2>/dev/null || true)"
korsai setup
after="$(rustup default 2>/dev/null || true)"
if [ "$after" != "$default" ]; then
  echo "korsai setup changed the default toolchain from '$default' to '$after'" >&2
  exit 1
fi

korsai check | tee "$tmp/after"
grep -q "korsai: no findings" "$tmp/after"
cargo-korsai korsai --version

# `korsai fix` must ask the same toolchain what this platform is: code of another one uses
# the function.
mkdir -p "$tmp/other/src"
cat > "$tmp/other/Cargo.toml" <<'TOML'
[package]
name = "other"
version = "0.1.0"
edition = "2024"
TOML
cat > "$tmp/other/src/main.rs" <<'RUST'
fn main() {
    here();
}
#[cfg(any(unix, windows))]
fn here() {}
#[cfg(not(any(unix, windows)))]
fn here() {
    only_elsewhere();
}
pub fn only_elsewhere() {}
RUST
cd "$tmp/other"
# Exits with 1 because the finding stays.
korsai fix --dry-run --allow-dirty > "$tmp/fix" || true
cat "$tmp/fix"
grep -q "would fix 0 findings" "$tmp/fix"
