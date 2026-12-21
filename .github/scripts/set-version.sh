#!/usr/bin/env bash
#
# Records the released version in Cargo.toml, Cargo.lock, MODULE.bazel, and docs/bazel.md.
#
# The release workflow writes these in the same commit that cuts CHANGELOG.md, so the
# binary's --version output, the workspace lockfile, and the changelog entry can never
# drift apart.
#
#   set-version.sh 0.1.0
#
# Idempotent: files that already record the version are left unchanged.
set -euo pipefail

version=${1:?usage: set-version.sh <version>}

fail() {
    echo "$*" >&2
    exit 1
}

case "$version" in
    v*) fail "Pass the version without the leading v, got '$version'." ;;
esac
grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.-]+)?$' <<<"$version" ||
    fail "'$version' is not a version; expected MAJOR.MINOR.PATCH."

[ -f Cargo.toml ] || fail "No Cargo.toml in current directory."
[ -f Cargo.lock ] || fail "No Cargo.lock in current directory."
[ -f MODULE.bazel ] || fail "No MODULE.bazel in current directory."
[ -f docs/bazel.md ] || fail "No docs/bazel.md in current directory."

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

# Update only the version inside [package] in Cargo.toml.
awk -v version="$version" '
    /^\[package\]/ { in_section = 1; print; next }
    /^\[/ { in_section = 0 }
    in_section && /^version = "/ && !replaced {
        print "version = \"" version "\""
        replaced = 1
        next
    }
    { print }
    END {
        if (!replaced) {
            print "No version field found under [package] in Cargo.toml." > "/dev/stderr"
            exit 1
        }
    }
' Cargo.toml >"$tmp"
cat "$tmp" >Cargo.toml

# Keep the korsai crate version in Cargo.lock synchronized so --locked builds pass.
awk -v version="$version" '
    /^name = "korsai"$/ { want_ver = 1; print; next }
    want_ver && /^version = "/ {
        print "version = \"" version "\""
        want_ver = 0
        updated++
        next
    }
    { want_ver = 0; print }
    END {
        if (updated != 1) {
            print "Expected 1 korsai package in Cargo.lock, updated " (updated + 0) "." > "/dev/stderr"
            exit 1
        }
    }
' Cargo.lock >"$tmp"
cat "$tmp" >Cargo.lock

# Keep the Bazel module version synchronized with Cargo.toml.
awk -v version="$version" '
    /^module\(/ { in_module = 1; print; next }
    in_module && /^\)/ { in_module = 0 }
    in_module && /^[[:space:]]*version = "/ && !replaced {
        print "    version = \"" version "\","
        replaced = 1
        next
    }
    { print }
    END {
        if (!replaced) {
            print "No version field found inside module(...) in MODULE.bazel." > "/dev/stderr"
            exit 1
        }
    }
' MODULE.bazel >"$tmp"
cat "$tmp" >MODULE.bazel

# Keep the Bazel quick-start snippet in docs/bazel.md synchronized with the release tag.
awk -v version="$version" '
    /^bazel_dep\(name = "korsai", version = "/ {
        print "bazel_dep(name = \"korsai\", version = \"" version "\")"
        updated++
        next
    }
    /^[[:space:]]*strip_prefix = "korsai-/ {
        print "    strip_prefix = \"korsai-" version "\","
        updated++
        next
    }
    /^[[:space:]]*urls = \["https:\/\/github\.com\/PfauLabs\/korsai\/archive\/refs\/tags\/v/ {
        print "    urls = [\"https://github.com/PfauLabs/korsai/archive/refs/tags/v" version ".tar.gz\"],"
        updated++
        next
    }
    /^korsai\.download\(/ { in_download = 1; print; next }
    in_download && /^\)/ { in_download = 0 }
    in_download && /^[[:space:]]*version = "/ {
        print "    version = \"" version "\","
        updated++
        next
    }
    { print }
    END {
        if (updated != 4) {
            print "Expected 4 version lines in docs/bazel.md, updated " (updated + 0) "." > "/dev/stderr"
            exit 1
        }
    }
' docs/bazel.md >"$tmp"
cat "$tmp" >docs/bazel.md

echo "Set version to $version in Cargo.toml, Cargo.lock, MODULE.bazel, and docs/bazel.md."
