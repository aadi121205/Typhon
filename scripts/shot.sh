#!/usr/bin/env bash
# Render typhon-gui to a PNG on a private X display. usage: shot.sh OUT.png [typhon-gui options]
# Uses a throwaway config unless TYPHON_CONFIG is set, so the user's settings are never changed.
set -euo pipefail
out=$1; shift; bin=${TYPHON_GUI:-$(dirname "$0")/../target/debug/typhon-gui}
export TYPHON_CONFIG=${TYPHON_CONFIG:-$(mktemp -d)/config.toml}
exec env -u WAYLAND_DISPLAY GDK_BACKEND=x11 GSK_RENDERER="${GSK_RENDERER:-cairo}" timeout 55 xvfb-run -a -s "-screen 0 1920x1080x24" "$bin" --screenshot "$out" "$@"
