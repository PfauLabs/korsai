#!/usr/bin/env bash
# End-to-end verification of the Buck2 integration (buck2/) with the project in examples/buck2/.
#
# Usage:
#   scripts/test-buck2.sh <path-to-korsai-bundle-archive>
set -euo pipefail

BUNDLE="${1:?usage: scripts/test-buck2.sh <bundle-archive>}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUCK2_BIN="${BUCK2_BIN:-buck2}"

if [ ! -f "$BUNDLE" ]; then
    echo "error: bundle archive does not exist: $BUNDLE" >&2
    exit 1
fi
if ! BUCK2_BIN="$(command -v "$BUCK2_BIN")"; then
    echo "error: buck2 not found; put it on PATH or set BUCK2_BIN" >&2
    exit 1
fi
case "$BUCK2_BIN" in
    /*) ;;
    *) BUCK2_BIN="$(pwd)/$BUCK2_BIN" ;;
esac

# Buck2 needs the korsai cell and the bundle inside the project, so work on a copy of it.
project="$(mktemp -d)"
cleanup() {
    (cd "$project" && "$BUCK2_BIN" kill >/dev/null 2>&1) || true
    rm -rf "$project"
}
trap cleanup EXIT
cp -R "$ROOT/examples/buck2/." "$project"
mkdir -p "$project/korsai" "$project/none" "$project/bundle"
cp -R "$ROOT/buck2" "$project/korsai/buck2"
tar -xzf "$BUNDLE" -C "$project/bundle" --strip-components 1
# Hashing the files, unlike waiting for change events, never misses the edit of step 5.
cat >"$project/.buckconfig.local" <<'CONFIG'
[external_cells]
  korsai = disabled
[buck2]
  file_watcher = fs_hash_crawler
CONFIG
cd "$project"

expect() {
    if ! grep -qF -- "$2" <<<"$1"; then
        printf '%s\n' "$1" >&2
        echo "error: expected '$2' in the output above" >&2
        exit 1
    fi
}

expect_failure() {
    local out
    if out="$("$BUCK2_BIN" "$@" 2>&1)"; then
        printf '%s\n' "$out" >&2
        echo "error: expected 'buck2 $*' to fail" >&2
        exit 1
    fi
    printf '%s\n' "$out"
}

echo "==> 1. Normal tests on the stable toolchain skip korsai_test"
out="$("$BUCK2_BIN" test //... 2>&1)" || {
    printf '%s\n' "$out" >&2
    exit 1
}
expect "$out" "Pass 3. Fail 0."

echo "==> 2. Clean targets pass (korsai.toml, inline korsai-ignore, vendored crate left out)"
out="$("$BUCK2_BIN" test -c korsai.enabled=true //:korsai_clean 2>&1)" || {
    printf '%s\n' "$out" >&2
    exit 1
}
expect "$out" "korsai: no findings (1 suppressed)"

echo "==> 3. Sloppy targets fail with findings in the project's own files"
out="$(expect_failure test -c korsai.enabled=true //:korsai_sloppy)"
expect "$out" "error[silent-error]"
expect "$out" "error[unwired-code]: \`sloppy_lib::test_only_dead_helper\` is only referenced from tests"
expect "$out" "crates/sloppy_lib/src/lib.rs"

echo "==> 4. buck2 run forwards flags to korsai check"
out="$(expect_failure run -c korsai.enabled=true //:korsai_sloppy -- --only silent-error --format json)"
expect "$out" '"count": 1'

echo "==> 5. A crate that does not compile shows the compiler's message"
echo 'pub fn broken() -> u32 { "text" }' >>crates/sloppy_lib/src/lib.rs
out="$(expect_failure test -c korsai.enabled=true //:korsai_sloppy)"
expect "$out" "mismatched types"

echo "==> 6. Without the option the target is refused with the reason"
out="$(expect_failure test //:korsai_clean)"
expect "$out" "korsai//buck2:enabled"

echo "Buck2 integration test passed."
