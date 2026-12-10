#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
fail() { printf '%s\n' "$*" >&2; exit 1; }
identity=${MICHELLE_SIGNING_IDENTITY:-}
notary_profile=${MICHELLE_NOTARY_PROFILE:-NOTARY}
build_number=${MICHELLE_BUILD_NUMBER:-}
volume_name=Michelle
output=
local_only=0 adhoc=0 self_signed=0 skip_build=0 skip_notarize=0 force=0 explicit_identity=0
while (( $# )); do
  case "$1" in
    --help|-h)
      cat <<'HELP'
Usage: bash scripts/release.sh [options]
Build, sign and package a DMG, ZIP and release notes.
By default the notarized artifacts are published to R2.
  --local  --force  --adhoc  --self-signed  --skip-notarize  --skip-build
  --output|-o <path>  --volume-name <name>  --build-number <number>
  --signing-identity <identity>  --notary-profile <profile>
HELP
      exit 0 ;;
    --local) local_only=1 ;;
    --force) force=1 ;;
    --adhoc) adhoc=1 ;;
    --self-signed) self_signed=1; skip_notarize=1 ;;
    --skip-build) skip_build=1 ;;
    --skip-notarize) skip_notarize=1 ;;
    --output|-o|--volume-name|--build-number|--signing-identity|--notary-profile)
      (( $# >= 2 )) && [[ -n "$2" && "$2" != --* ]] || fail "Missing value for $1."
      case "$1" in
        --output|-o) output=$2 ;;
        --volume-name) volume_name=$2 ;;
        --build-number) build_number=$2 ;;
        --signing-identity) identity=$2; explicit_identity=1 ;;
        --notary-profile) notary_profile=$2 ;;
      esac
      shift ;;
    *) fail "Unknown option: $1" ;;
  esac
  shift
done
if (( adhoc )); then
  (( !self_signed )) || fail "Use either --adhoc or --self-signed."
  (( !explicit_identity )) || fail "Use either --adhoc or --signing-identity."
  identity=-
  skip_notarize=1
fi
[[ -n "$identity" ]] || fail "Set MICHELLE_SIGNING_IDENTITY or pass --signing-identity (or use --adhoc)."
[[ -z "$build_number" || "$build_number" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]] || fail 'Invalid build number.'
[[ "$volume_name" =~ [^[:space:]] && "$volume_name" != */* && ${#volume_name} -le 27 ]] || fail 'Invalid DMG volume name.'
for tool in cargo codesign diskutil ditto; do
  command -v "$tool" >/dev/null || fail "Required tool not found: $tool"
done

tools() { cargo run --locked --quiet -p michelle-tools -- "$@"; }
version=$(tools version)
short_version=${version%%-*}
if [[ -z "$build_number" ]]; then
  [[ "$short_version" =~ ^([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})$ ]] || fail 'Pass --build-number for this Cargo version.'
  build_number=$((10#${BASH_REMATCH[1]} * 1000000 + 10#${BASH_REMATCH[2]} * 1000 + 10#${BASH_REMATCH[3]}))
fi
dmg_name="Michelle-$version.dmg"
zip="dist/Michelle-$version.zip"
notes="dist/Michelle-$version.md"
output=${output:-dist/$dmg_name}
case "$output" in /*) ;; *) output="$PWD/$output" ;; esac
[[ "$output" =~ \.[dD][mM][gG]$ ]] || fail 'Output path must end in .dmg.'
[[ ! -d "$output" ]] || fail 'Output path points to a directory.'
publishing=0
remote="${MICHELLE_R2_REMOTE:-r2}:${MICHELLE_R2_BUCKET:-michelle-releases}"
if (( !local_only && !skip_notarize )); then
  publishing=1
  listing=$(rclone lsf "$remote" --s3-no-check-bucket)
  if (( !force )) && grep -Fxq "${zip##*/}" <<< "$listing"; then
    fail "${zip##*/} is already published; bump the version or pass --force."
  fi
fi

if (( skip_build )); then
  for binary in michelle michelle_js_repl michelle-daemon; do
    [[ -x "${CARGO_TARGET_DIR:-target}/release/$binary" ]] || fail "Missing release executable: $binary. Build first."
  done
fi
MICHELLE_CODESIGN_IDENTITY="$identity" MICHELLE_CODESIGN_SELF_SIGNED="$self_signed" \
  MICHELLE_SKIP_CARGO_BUILD="$skip_build" MICHELLE_BUNDLE_VERSION="$short_version" \
  MICHELLE_BUNDLE_BUILD_NUMBER="$build_number" sh scripts/bundle.sh release
app="${CARGO_TARGET_DIR:-target}/release/Michelle.app"
verify_app() {
  local contents="$1/Contents"
  test -x "$contents/MacOS/Michelle"
  test -x "$contents/MacOS/michelle-daemon"
  test -x "$contents/Resources/michelle_js_repl"
  test -s "$contents/Resources/skills/michelle-computer-use/SKILL.md"
  test -s "$contents/Resources/computer-use/pi-extension.ts"
  test -d "$contents/Helpers/Michelle Computer Use.app"
  codesign --verify --deep --strict "$1"
  tools repl-smoke "$contents/Resources/michelle_js_repl"
}
verify_app "$app"

temporary=$(mktemp -d "${TMPDIR:-/tmp}/michelle-dmg.XXXXXX")
writable_image="$temporary/staging.asif"
image="$temporary/$dmg_name"
background_asset=resources/dmg-background.jpg
background_path=".background/${background_asset##*/}"
mkdir -p "$temporary/root/.background" "$temporary/mount"
mounted=0
cleanup() {
  if (( mounted )) && ! diskutil eject "$temporary/mount" >&2; then
    echo "Temporary mount retained at $temporary." >&2
    return
  fi
  rm -rf "$temporary"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

ditto "$app" "$temporary/root/Michelle.app"
ln -s /Applications "$temporary/root/Applications"
cp "$background_asset" "$temporary/root/$background_path"
mkdir -p dist "$(dirname "$output")"
diskutil image create from --format ASIF --volumeName "$volume_name" "$temporary/root" "$writable_image"
diskutil image attach --mountOptions nobrowse --mountPoint "$temporary/mount" "$writable_image"
mounted=1
# diskutil excludes .DS_Store from the source directory. The background alias
# needs the volume identity assigned during image creation.
xcrun clang -fobjc-arc -Wno-deprecated-declarations -framework Foundation -framework CoreServices \
  scripts/dmg-layout.m -o "$temporary/dmg-layout"
"$temporary/dmg-layout" resources/dmg-layout.ds_store "$temporary/layout.ds_store" \
  "$temporary/mount/$background_path" "$volume_name"
cp "$temporary/layout.ds_store" "$temporary/mount/.DS_Store"
diskutil eject "$temporary/mount"
mounted=0
diskutil image create from --format ULFO "$writable_image" "$image"
if (( adhoc )); then
  codesign --force --sign - "$image"
else
  timestamp=--timestamp
  if (( self_signed )); then timestamp=--timestamp=none; fi
  codesign --force "$timestamp" --sign "$identity" "$image"
fi
codesign --verify "$image"

diskutil image attach --readOnly --mountOptions nobrowse --mountPoint "$temporary/mount" "$image"
mounted=1
verify_app "$temporary/mount/Michelle.app"
cmp -s "$temporary/layout.ds_store" "$temporary/mount/.DS_Store" || fail 'Invalid Finder layout in DMG.'
cmp -s "$background_asset" "$temporary/mount/$background_path" || fail 'Invalid Finder background in DMG.'
[[ "$(readlink "$temporary/mount/Applications")" == /Applications ]] || fail 'Invalid Applications link in DMG.'
diskutil eject "$temporary/mount"
mounted=0

if (( !skip_notarize )); then
  report=$(xcrun notarytool submit "$image" --keychain-profile "$notary_profile" --wait --output-format json)
  # notarytool returns JSON, which plutil can read on macOS.
  printf '%s\n' "$report" | plutil -extract status raw -o - - | grep -Fxq Accepted || fail "Notarization failed: $report"
  xcrun stapler staple -v "$image"
  xcrun stapler validate -v "$image"
  spctl --assess --type open --context context:primary-signature --verbose=2 "$image"
  xcrun stapler staple -v "$app"
fi

mv -f "$image" "$output"
ditto -c -k --keepParent "$app" "$zip"
tools release-notes "$version" > "$notes"
if (( publishing )); then
  for artifact in "$output" "$zip" "$notes"; do
    name=${artifact##*/}
    if [[ "$artifact" == "$output" ]]; then name=$dmg_name; fi
    rclone copyto "$artifact" "$remote/$name" --s3-no-check-bucket \
      --header-upload 'Cache-Control: public, max-age=31536000, immutable' --progress
  done
fi
printf 'DMG ready: %s\nZIP ready: %s\n' "$output" "$zip"
