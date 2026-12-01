#!/usr/bin/env bash
#
# Write the built app's minimum macOS into the release's latest.json.
#
# Usage: TAG=v1.2.3 REPO=owner/name stamp-macos-floor.sh <Juno.app/Contents/Info.plist>
#
# The updater holds back a build this Mac is too old to open, and this field is
# how it knows (src-tauri/src/updater.rs, FEED_MACOS_FLOOR_KEY). The value is
# read from the built Info.plist because that is what macOS enforces. The
# updater's signature covers the app archive, not the manifest, so adding a
# field leaves it valid.

set -euo pipefail

plist="${1:?usage: stamp-macos-floor.sh <Info.plist>}"
: "${TAG:?}" "${REPO:?}"
PLISTBUDDY="${PLISTBUDDY:-/usr/libexec/PlistBuddy}"

# Asked separately from the download, so that only a release which truly lists
# no manifest is skipped. A download that merely failed must stop the release.
assets="$(gh release view "$TAG" --repo "$REPO" --json assets --jq '.assets[].name')"
if ! grep -qx 'latest.json' <<<"$assets"; then
  echo "::warning::$TAG published no latest.json; there is no macOS floor to declare."
  exit 0
fi

if ! floor="$("$PLISTBUDDY" -c 'Print :LSMinimumSystemVersion' "$plist")"; then
  echo "::error::could not read LSMinimumSystemVersion from $plist."
  exit 1
fi
if ! [[ "$floor" =~ ^[1-9][0-9]*(\.[0-9]+){0,2}$ ]]; then
  echo "::error::LSMinimumSystemVersion in $plist is '$floor', not a macOS version."
  exit 1
fi

dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
gh release download "$TAG" --repo "$REPO" --pattern latest.json --dir "$dir" --clobber
jq --arg floor "$floor" '.macosMinimumSystemVersion = $floor' "$dir/latest.json" >"$dir/stamped.json"
mv "$dir/stamped.json" "$dir/latest.json"

# --clobber deletes the old asset before uploading, so a failed upload can leave
# the release with no manifest at all. Try again before giving up.
for attempt in 1 2 3; do
  if gh release upload "$TAG" "$dir/latest.json" --repo "$REPO" --clobber; then
    echo "$TAG declares macOS $floor or later."
    exit 0
  fi
  [ "$attempt" = 3 ] || sleep "${RETRY_SLEEP:-15}"
done
echo "::error::could not upload latest.json to $TAG. The release may now have none; re-dispatch this tag."
exit 1
