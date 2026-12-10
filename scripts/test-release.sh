#!/bin/sh
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
sandbox=$(mktemp -d)
trap 'rm -rf "$sandbox"' EXIT
cd "$sandbox"
cp -R "$root/resources" .
mkdir -p bin scripts sdk target/release
touch sdk/libcua_driver_sdk.dylib sdk/cua_driver_abi.h sdk/cua-host.h
touch target/release/michelle target/release/michelle_js_repl target/release/michelle-daemon
chmod +x target/release/*
printf '%s\n' 'printf "%s/sdk\n" "$PWD"' > scripts/cua-host.sh
cat > bin/cargo <<'MOCK'
#!/bin/sh
set -eu
while [ "$1" != -- ]; do shift; done
shift
case "$1" in
  cua-api) echo 'Computer Use fixture' > "$3" ;;
  version) echo '0.1.0' ;;
  repl-smoke) test -x "$2" ;;
  release-notes) echo 'Release notes fixture' ;;
  *) exit 1 ;;
esac
MOCK
cat > bin/xcrun <<'MOCK'
#!/bin/sh
if [ "$1" = clang ]; then
  exec /usr/bin/xcrun "$@"
fi
if [ "$2" = "-version" ]; then
  echo 'Swift fixture'
else
  while [ "$#" -gt 0 ]; do
    if [ "$1" = "-o" ]; then : > "$2"; break; fi
    shift
  done
fi
MOCK
cat > bin/codesign <<'MOCK'
#!/bin/sh
printf '<%s>' "$@" >> "$SIGNING_LOG"
printf '\n' >> "$SIGNING_LOG"
MOCK
for mock in plutil xattr; do
  printf '%s\n' '#!/bin/sh' 'exit 0' > "bin/$mock"
done
chmod +x bin/*
export PATH="$sandbox/bin:$PATH"
export SIGNING_LOG="$sandbox/signing.log"
export CARGO_TARGET_DIR=target MICHELLE_SKIP_CARGO_BUILD=1
for mode in self-signed developer-id adhoc; do
  : > "$SIGNING_LOG"
  MICHELLE_CODESIGN_IDENTITY="Fixture Signing"
  MICHELLE_CODESIGN_SELF_SIGNED=0
  case "$mode" in
    self-signed) MICHELLE_CODESIGN_SELF_SIGNED=1 ;;
    adhoc) MICHELLE_CODESIGN_IDENTITY=- ;;
  esac
  export MICHELLE_CODESIGN_IDENTITY MICHELLE_CODESIGN_SELF_SIGNED
  sh "$root/scripts/bundle.sh" release
  signatures=$(grep -F '<--sign>' "$SIGNING_LOG")
  test "$(printf '%s\n' "$signatures" | wc -l | tr -d ' ')" = 5
  printf '%s\n' "$signatures" | sed -E 's@^.*(/Frameworks/libcua_driver_sdk.dylib|/Michelle Computer Use.app|/Resources/michelle_js_repl|/MacOS/michelle-daemon|/Michelle.app)>$@\1@' > signatures
  diff - signatures <<'ORDER'
/Frameworks/libcua_driver_sdk.dylib
/Michelle Computer Use.app
/Resources/michelle_js_repl
/MacOS/michelle-daemon
/Michelle.app
ORDER
  test "$(grep -c '<--verify>' "$SIGNING_LOG")" = 3
  test "$(grep -Fc "<--sign><$MICHELLE_CODESIGN_IDENTITY>" "$SIGNING_LOG")" = 5
  case "$mode" in
    self-signed) test "$(grep -Fc '<--options><0><--timestamp=none>' "$SIGNING_LOG")" = 5 ;;
    developer-id) test "$(grep -Fc '<--options><runtime><--timestamp>' "$SIGNING_LOG")" = 5 ;;
    adhoc) if grep -Eq '<--options>|<--timestamp' "$SIGNING_LOG"; then exit 1; fi ;;
  esac
done
if bash "$root/scripts/release.sh" --adhoc --self-signed > result 2>&1; then
  exit 1
fi
grep -F 'Use either --adhoc or --self-signed' result

# Exercise native DMG creation and mounting with a fixture app.
cp "$root/scripts/bundle.sh" "$root/scripts/release.sh" "$root/scripts/dmg-layout.m" scripts/
bash scripts/release.sh --local --adhoc --skip-build --volume-name 'Michelle Test'
test -s dist/Michelle-0.1.0.dmg
test -s dist/Michelle-0.1.0.zip
grep -Fxq 'Release notes fixture' dist/Michelle-0.1.0.md

# Xcode can have a compiler stub even when the Metal component is missing.
cat > bin/xcrun <<'MOCK'
#!/bin/sh
for argument do
  if [ "$argument" = "--find" ]; then exit 0; fi
done
test -f metal-installed
MOCK
cat > bin/xcodebuild <<'MOCK'
#!/bin/sh
set -eu
test "$*" = '-downloadComponent MetalToolchain'
touch metal-installed
echo download >> metal-downloads
MOCK
chmod +x bin/xcodebuild
sh "$root/scripts/install-metal.sh"
sh "$root/scripts/install-metal.sh"
test "$(cat metal-downloads)" = download
