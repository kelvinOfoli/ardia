#!/usr/bin/env bash
set -euo pipefail
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir -m 700 "$scratch/runtime" "$scratch/data"
sudo apt-get update -qq >"$scratch/apt.log" 2>&1
if ! sudo apt-get install -y -qq --no-install-recommends pkg-config xvfb xauth libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-dev libx11-xcb-dev libxcb1-dev libvulkan1 mesa-vulkan-drivers libasound2-dev libssl-dev dbus gnome-keyring >>"$scratch/apt.log" 2>&1; then
  tail -20 "$scratch/apt.log"
  exit 1
fi
export CARGO_PROFILE_TEST_DEBUG=0
export XDG_RUNTIME_DIR="$scratch/runtime" XDG_DATA_HOME="$scratch/data"
dbus-run-session -- bash -c 'printf ardia-ci | gnome-keyring-daemon --unlock --components=secrets >/dev/null && exec scripts/gpui-checks.sh --crates ardia-app,ardia-state fmt clippy test schema'
