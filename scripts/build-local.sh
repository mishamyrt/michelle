#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
identity=${MICHELLE_SIGNING_IDENTITY:-}
if [ -z "$identity" ]; then
  identity=$(security find-identity -p codesigning | awk '/"Michelle Signing"/ { print $2; exit }')
fi
if [ -z "$identity" ]; then
  echo 'Install the "Michelle Signing" certificate and private key, or set MICHELLE_SIGNING_IDENTITY.' >&2
  exit 1
fi

version=$(cargo run --locked --quiet -p michelle-tools -- version)
MICHELLE_CODESIGN_IDENTITY="$identity" MICHELLE_CODESIGN_SELF_SIGNED=1 \
  MICHELLE_BUNDLE_VERSION="$version" MICHELLE_BUNDLE_BUILD_NUMBER="$version" \
  exec sh scripts/bundle.sh release
