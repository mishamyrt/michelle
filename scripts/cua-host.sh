#!/bin/sh
set -eu

# Keep the patched SDK workspace and its Cargo.lock separate from Michelle's.
cd "$(dirname "$0")/.."
root=$PWD
revision=1b50c02e2d34734f64d2d22f54eb76cc97b4a663
version=0.28.0
extension="$root/resources/computer-use/cua-host.rs"
header="$root/resources/computer-use/cua-host.h"
toolchain=$(rustup show active-toolchain | awk 'NR == 1 {print $1}')
compiler=$(rustc "+$toolchain" -vV && printf '.')
key=$( { printf '%s' "$revision"; cat "$extension" "$header"; printf '%s' "${compiler%.}"; } | shasum -a 256 | cut -d ' ' -f 1)
cache="$root/.michelle-cache/cua-host"
destination="$cache/$key"
library=libcua_driver_sdk.dylib
if [ -f "$destination/$library" ]; then
  printf '%s\n' "$destination"
  exit 0
fi

mkdir -p "$cache"
lock="$cache/build.lock"
# The source checkout and Cargo target directory are shared between cache keys.
until shlock -f "$lock" -p "$$"; do sleep 1; done
staging=
trap 'if [ -n "$staging" ]; then rm -rf "$staging"; fi; rm -f "$lock"' EXIT
trap 'exit 1' HUP INT TERM
if [ -f "$destination/$library" ]; then
  printf '%s\n' "$destination"
  exit 0
fi
source="$cache/$revision"
staging=$(mktemp -d "$cache/.host-XXXXXX")
if [ ! -f "$source/libs/cua-driver/rust/Cargo.lock" ]; then
  git clone --quiet --depth 1 --branch "cua-driver-rs-v$version" --filter=blob:none --sparse https://github.com/trycua/cua.git "$staging/source"
  [ "$(git -C "$staging/source" rev-parse HEAD)" = "$revision" ] || { echo "Cua source revision mismatch" >&2; exit 1; }
  git -C "$staging/source" sparse-checkout set libs/cua-driver/rust libs/cua-driver/contract
  mv "$staging/source" "$source"
fi
sdk="$source/libs/cua-driver/rust"
abi=libs/cua-driver/rust/crates/cua-driver-sdk/src/abi.rs
{ git -C "$source" show "$revision:$abi"; printf '\n'; cat "$extension"; } > "$staging/abi.rs"
if ! cmp -s "$staging/abi.rs" "$source/$abi"; then
  cp "$staging/abi.rs" "$source/$abi"
fi
echo "Building Cua SDK native cursor host..." >&2
(cd "$sdk" && cargo "+$toolchain" build --locked --release --target-dir "$cache/target" -p cua-driver-sdk) >&2
mkdir "$staging/sdk"
cp "$cache/target/release/$library" "$sdk/include/cua_driver_abi.h" "$header" "$staging/sdk/"
mv "$staging/sdk" "$destination"
printf '%s\n' "$destination"
