#!/usr/bin/env bash
# Package a standalone, relocatable korsai bundle containing:
#   bin/{korsai,korsai-driver,rustc,cargo}
#   bin/cargo-korsai -> korsai   (so `cargo korsai` works once bin/ is on PATH)
#   lib/{libLLVM.*,librustc_driver-*}
#   lib/rustlib/<host>/lib/{*.rlib,libstd-*,libtest-*}
#   lib/rustlib/<host>/bin/
#   LICENSE, THIRD_PARTY_LICENSES
# and, for cargo-binstall, a second archive <bundle>-binstall with the three korsai
# executables and the licenses only.
#
# On Windows (run from Git Bash) the binaries end in .exe, cargo-korsai.exe is a copy,
# the compiler DLLs sit in bin/ next to korsai-driver.exe (Windows has no rpath and
# looks for DLLs next to the executable), and the archive is a .zip.
#
# Usage:
#   scripts/package-bundle.sh [output_dir] [version_tag]
#
# Honors CARGO_TARGET_DIR (default: target/). Linux release bundles are built inside an
# old-glibc container by .github/scripts/build-linux-bundle.sh, which calls this script.
#
# Fails when a packaged binary still embeds the build machine's sysroot path or carries
# an absolute rpath: such a bundle works on the build host and nowhere else.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${1:-$ROOT/dist}"
VERSION="${2:-$(awk -F'"' '/^version =/{print $2; exit}' "$ROOT/Cargo.toml")}"
HOST="$(rustc -vV | awk '/^host:/{print $2}')"
SYSROOT="$(rustc --print sysroot)"

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

WINDOWS=0
EXE=""
ARCHIVE_EXT="tar.gz"
# Paths for this shell's own tools; rustc prints C:\... on Windows.
SYSROOT_DIR="$SYSROOT"
case "$HOST" in
  *-windows-*)
    WINDOWS=1
    EXE=".exe"
    ARCHIVE_EXT="zip"
    SYSROOT_DIR="$(cygpath -u "$SYSROOT")"
    ;;
esac

BUNDLE_NAME="korsai-${VERSION}-${HOST}"
STAGE_DIR="$OUT_DIR/$BUNDLE_NAME"
ARCHIVE="$OUT_DIR/${BUNDLE_NAME}.${ARCHIVE_EXT}"

echo "Building korsai (${VERSION}) for ${HOST} with portable rpath..."
# rustc-dev ships compiler sources, so panic locations inlined from rustc crates would
# otherwise embed this machine's sysroot path in korsai-driver. The encoded form keeps a
# sysroot path containing spaces intact.
(cd "$ROOT" && KORSAI_PORTABLE_RPATH=1 \
  CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=${SYSROOT}=/rustc-sysroot" \
  cargo build --release --locked --bins)

rm -rf "$STAGE_DIR" "$ARCHIVE" "${ARCHIVE}.sha256"
mkdir -p \
  "$STAGE_DIR/bin" \
  "$STAGE_DIR/lib" \
  "$STAGE_DIR/lib/rustlib/$HOST/lib"

# 1. korsai binaries + matching rustc & cargo
cp "$TARGET_DIR/release/korsai$EXE" "$STAGE_DIR/bin/korsai$EXE"
cp "$TARGET_DIR/release/korsai-driver$EXE" "$STAGE_DIR/bin/korsai-driver$EXE"
# Cargo runs `cargo-korsai korsai <args>` for `cargo korsai`; korsai skips that argument
# and finds its driver through the canonicalized executable path, so a symlink suffices.
# Windows gets the cargo-korsai binary itself.
if [ "$WINDOWS" -eq 1 ]; then
  cp "$TARGET_DIR/release/cargo-korsai.exe" "$STAGE_DIR/bin/cargo-korsai.exe"
else
  ln -s korsai "$STAGE_DIR/bin/cargo-korsai"
fi
cp "$SYSROOT_DIR/bin/rustc$EXE" "$STAGE_DIR/bin/rustc$EXE"
if [ -f "$SYSROOT_DIR/bin/cargo$EXE" ]; then
  cp "$SYSROOT_DIR/bin/cargo$EXE" "$STAGE_DIR/bin/cargo$EXE"
fi
cp "$ROOT/LICENSE" "$ROOT/THIRD_PARTY_LICENSES" "$STAGE_DIR/"

# 2. Core compiler shared libraries needed at runtime by korsai-driver and rustc
shopt -s nullglob
for lib in \
  "$SYSROOT_DIR"/lib/libLLVM*.dylib \
  "$SYSROOT_DIR"/lib/libLLVM*.so* \
  "$SYSROOT_DIR"/lib/librustc_driver*.dylib \
  "$SYSROOT_DIR"/lib/librustc_driver*.so*; do
  cp -a "$lib" "$STAGE_DIR/lib/"
done
for dll in "$SYSROOT_DIR"/bin/*.dll; do
  cp -a "$dll" "$STAGE_DIR/bin/"
done

# 3. Standard library rlibs (plus their paired split .rmeta files) and runtime dylibs,
#    skipping the ~250 MB of rustc-dev compiler-internal .rmeta files.
TARGET_LIB="$SYSROOT_DIR/lib/rustlib/$HOST/lib"
for f in "$TARGET_LIB"/*.rlib; do
  cp -a "$f" "$STAGE_DIR/lib/rustlib/$HOST/lib/"
  rmeta="${f%.rlib}.rmeta"
  if [ -f "$rmeta" ]; then
    cp -a "$rmeta" "$STAGE_DIR/lib/rustlib/$HOST/lib/"
  fi
done
for f in \
  "$TARGET_LIB"/libstd-*.dylib \
  "$TARGET_LIB"/libstd-*.so \
  "$TARGET_LIB"/libtest-*.dylib \
  "$TARGET_LIB"/libtest-*.so \
  "$TARGET_LIB"/std-*.dll \
  "$TARGET_LIB"/test-*.dll; do
  cp -a "$f" "$STAGE_DIR/lib/rustlib/$HOST/lib/"
done

# 4. The linker and helpers rustc itself ships (rust-lld, gcc-ld, ...), used for build scripts
#    and proc-macros. Not the llvm-tools component's tools next to them: rustc never runs
#    those, and on Windows they are statically linked, half a gigabyte.
TOOLS_DIR="$SYSROOT_DIR/lib/rustlib/$HOST/bin"
mkdir -p "$STAGE_DIR/lib/rustlib/$HOST/bin"
for tool in "$TOOLS_DIR"/{gcc-ld,rust-lld,rust-objcopy,wasm-component-ld}*; do
  cp -a "$tool" "$STAGE_DIR/lib/rustlib/$HOST/bin/"
done
shopt -u nullglob

# 5. Refuse to ship host build paths: the sysroot string anywhere in our own binaries,
#    an absolute rpath in them, or an rpath into this machine's sysroot or checkout in
#    anything packaged. (Upstream rust-lld keeps a dead rpath from Rust's own CI; that one
#    never resolves on a user's machine and is not ours to rewrite.)
rpaths() {
  case "$(uname -s)" in
    Darwin) otool -l "$1" | awk '$1 == "cmd" && $2 == "LC_RPATH" { getline; getline; print $2 }' ;;
    *) readelf -d "$1" 2>/dev/null | sed -n 's/.*(R[UN]*PATH).*\[\(.*\)\]$/\1/p' | tr ':' '\n' ;;
  esac
}

leaks=0
for bin in "$TARGET_DIR"/release/{korsai,korsai-driver,cargo-korsai}"$EXE"; do
  if LC_ALL=C grep -aqF "$SYSROOT" "$bin"; then
    echo "error: ${bin##*/} embeds the build sysroot path $SYSROOT" >&2
    leaks=1
  fi
done
while IFS= read -r -d '' file; do
  case "$(head -c 4 "$file" | od -An -tx1 | tr -d ' \n')" in
    7f454c46 | cffaedfe | cefaedfe | cafebabe) ;;
    *) continue ;;
  esac
  own=0
  case "$file" in "$STAGE_DIR/bin/korsai" | "$STAGE_DIR/bin/korsai-driver") own=1 ;; esac
  while IFS= read -r rpath; do
    # shellcheck disable=SC2016 # a literal $ORIGIN, as the dynamic linker spells it
    case "$rpath" in
      '' | @executable_path/* | @loader_path/* | '$ORIGIN' | '$ORIGIN'/*) continue ;;
      "$SYSROOT"* | "$ROOT"*) ;;
      *) [ "$own" -eq 1 ] || continue ;;
    esac
    echo "error: ${file#"$OUT_DIR"/} has a host-specific rpath: $rpath" >&2
    leaks=1
  done < <(rpaths "$file")
done < <([ "$WINDOWS" -eq 1 ] || find "$STAGE_DIR/bin" "$STAGE_DIR/lib" -type f -print0)
if [ "$leaks" -ne 0 ]; then
  echo "error: bundle leaks host build paths; was KORSAI_PORTABLE_RPATH=1 honored?" >&2
  exit 1
fi
echo "Host path check: no build sysroot or absolute rpath in the bundle."

# 6. Pack the archives. cargo-binstall installs the executables Cargo.toml declares and drops
#    everything else, so its archive has nothing else, and cargo-korsai as a real file.
BINSTALL_NAME="${BUNDLE_NAME}-binstall"
rm -rf "${OUT_DIR:?}/$BINSTALL_NAME" "$OUT_DIR/$BINSTALL_NAME".*
mkdir -p "$OUT_DIR/$BINSTALL_NAME"
for bin in korsai korsai-driver cargo-korsai; do
  cp "$TARGET_DIR/release/$bin$EXE" "$OUT_DIR/$BINSTALL_NAME/"
done
cp "$ROOT/LICENSE" "$ROOT/THIRD_PARTY_LICENSES" "$OUT_DIR/$BINSTALL_NAME/"

for name in "$BUNDLE_NAME" "$BINSTALL_NAME"; do
  file="${name}.${ARCHIVE_EXT}"
  if [ "$WINDOWS" -eq 1 ]; then
    (cd "$OUT_DIR" && 7z a -tzip -bd "$file" "$name" >/dev/null)
  else
    tar -C "$OUT_DIR" -czf "$OUT_DIR/$file" "$name"
  fi
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$OUT_DIR" && sha256sum "$file" > "$file.sha256")
  else
    (cd "$OUT_DIR" && shasum -a 256 "$file" > "$file.sha256")
  fi
done

echo "Bundle size: $(du -sh "$STAGE_DIR" | awk '{print $1}') unpacked, $(du -h "$ARCHIVE" | awk '{print $1}') compressed"
# Only a breakdown to read: Windows has no lib/lib*, and du's complaint must not fail the build.
(cd "$STAGE_DIR" && du -sh bin lib/rustlib/"$HOST"/lib lib/rustlib/"$HOST"/bin lib/lib* 2>/dev/null | sort -rh | head -n 6 | sed 's/^/  /') || true
echo "Packaged: $ARCHIVE"
cat "${ARCHIVE}.sha256"
