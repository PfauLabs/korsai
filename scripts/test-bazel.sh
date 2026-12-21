#!/usr/bin/env bash
# End-to-end verification of the first-class Bazel (`rules_rust`) integration in examples/bazel/.
#
# Usage:
#   scripts/test-bazel.sh <path-to-korsai-bundle-dir-or-archive>
set -euo pipefail

BUNDLE_PATH="${1:?usage: scripts/test-bazel.sh <bundle-dir-or-archive>}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

if [ ! -e "$BUNDLE_PATH" ]; then
    echo "error: bundle path does not exist: $BUNDLE_PATH" >&2
    exit 1
fi

# Resolve to an absolute path so Bazel's repository rule works from examples/bazel/.
case "$BUNDLE_PATH" in
    /*) ABS_BUNDLE="$BUNDLE_PATH" ;;
    *) ABS_BUNDLE="$(pwd)/$BUNDLE_PATH" ;;
esac

BAZEL_BIN="${BAZEL_BIN:-bazel}"
if ! command -v "$BAZEL_BIN" >/dev/null 2>&1; then
    if command -v bazelisk >/dev/null 2>&1; then
        BAZEL_BIN="bazelisk"
    else
        echo "error: neither bazel nor bazelisk found on PATH" >&2
        exit 1
    fi
fi

export KORSAI_LOCAL_BUNDLE="$ABS_BUNDLE"
cd "$ROOT/examples/bazel"

echo "==> 1. Normal stable Rust tests (without --config=korsai)"
"$BAZEL_BIN" test //...

echo "==> 2. Clean workspace korsai_test (honoring korsai.toml + inline korsai-ignore)"
clean_out="$("$BAZEL_BIN" test --config=korsai --test_output=all //:korsai_clean_test 2>&1)"
printf '%s\n' "$clean_out"
if ! printf '%s\n' "$clean_out" | grep -q "korsai: no findings (1 suppressed)"; then
    echo "error: expected 'korsai: no findings (1 suppressed)' in korsai_clean_test output" >&2
    exit 1
fi

echo "==> 3. Clean workspace korsai_check build action"
"$BAZEL_BIN" build --config=korsai //:korsai_clean_check

echo "==> 4. Standalone korsai_aspect invocation"
"$BAZEL_BIN" build --config=korsai \
    --aspects=@korsai//bazel:defs.bzl%korsai_aspect \
    --output_groups=+korsai_facts \
    //crates/app:app

echo "==> 5. Sloppy workspace korsai_test catches silent-error and unwired-code"
set +e
sloppy_out="$("$BAZEL_BIN" test --config=korsai --test_output=errors //:korsai_sloppy_test 2>&1)"
sloppy_status=$?
set -e
printf '%s\n' "$sloppy_out"
if [ "$sloppy_status" -eq 0 ]; then
    echo "error: expected //:korsai_sloppy_test to fail, but it passed" >&2
    exit 1
fi
for expected in "error\[silent-error\]" "error\[unwired-code\]" "crates/sloppy_lib/src/lib.rs"; do
    if ! printf '%s\n' "$sloppy_out" | grep -qE "$expected"; then
        echo "error: missing expected pattern '$expected' in sloppy test output" >&2
        exit 1
    fi
done

echo "==> 6. Missing --config=korsai fails fast with actionable error"
set +e
mismatch_out="$("$BAZEL_BIN" test //:korsai_clean_test 2>&1)"
mismatch_status=$?
set -e
if [ "$mismatch_status" -eq 0 ]; then
    echo "error: expected missing --config=korsai to fail at analysis time" >&2
    exit 1
fi
if ! printf '%s\n' "$mismatch_out" | grep -q -- "--config=korsai"; then
    printf '%s\n' "$mismatch_out" >&2
    echo "error: expected mismatch error to mention --config=korsai" >&2
    exit 1
fi

echo "Bazel integration test passed."
