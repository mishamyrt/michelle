#!/bin/sh
set -eu

if ! xcrun --toolchain Metal metal --version; then
  xcodebuild -downloadComponent MetalToolchain
fi
xcrun --toolchain Metal metal --version
