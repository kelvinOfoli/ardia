#!/usr/bin/env bash
# Makes sure Xcode's Metal toolchain is installed, which Blacksmith's macOS images leave out.
#
#   scripts/ci/metal-toolchain.sh        install it if `xcrun metal` doesn't run yet
#   scripts/ci/metal-toolchain.sh -h     this text
#
# Apple's asset catalog fails a fetch now and then (exit 70, "Failed fetching catalog"), so the download is tried four
# times, 20, 40 and 60 seconds apart. A finished download takes a few seconds to mount, so `xcrun metal` is then tried
# for up to 30 seconds. Exits 0 once `xcrun metal --version` runs, 1 otherwise. Every workflow and script that needs
# Metal calls this; scripts/ci/metal-toolchain.test.mjs fails on any other `-downloadComponent MetalToolchain`.
set -uo pipefail
case "${1:-}" in -h | --help) awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"; exit 0 ;; esac

xcrun metal --version >/dev/null 2>&1 && exit 0
for attempt in 1 2 3 4; do
  xcodebuild -downloadComponent MetalToolchain >&2 && break
  if [ "$attempt" = 4 ]; then
    echo "metal-toolchain: Apple's catalog didn't serve the Metal toolchain after 4 tries" >&2
    exit 1
  fi
  sleep $((attempt * 20))
done
for _ in 1 2 3 4 5 6; do
  xcodebuild -showComponent MetalToolchain >&2 || true
  xcrun metal --version >/dev/null 2>&1 && exit 0
  sleep 5
done
xcrun metal --version >&2 && exit 0
echo "metal-toolchain: the Metal toolchain didn't mount for Xcode $(xcodebuild -version | awk '/Build version/ { print $3 }')" >&2
exit 1
