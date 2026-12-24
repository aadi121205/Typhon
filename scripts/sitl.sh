#!/usr/bin/env bash
# Run an ArduPilot SITL instance inside the ros-ardupilot podman container.
# usage: sitl.sh copter|plane|rover [instance]   MAVLink on tcp:127.0.0.1:$((5760+10*instance))
set -euo pipefail
kind=${1:-copter}; inst=${2:-20}; box=${TYPHON_SITL_BOX:-ros-ardupilot}
H=/home/$USER/.distrobox-homes/ros-ardupilot; AP=$H/ardupilot
case $kind in
  copter) bin=arducopter; model=+;     def=default_params/copter.parm ;;
  plane)  bin=arduplane;  model=plane; def=models/plane.parm ;;
  rover)  bin=ardurover;  model=rover; def=default_params/rover.parm ;;
  *) echo "unknown vehicle: $kind" >&2; exit 2 ;;
esac
dir=${TYPHON_SITL_DIR:-${XDG_RUNTIME_DIR:-/tmp}/typhon-sitl}/$kind-$inst
mkdir -p "$dir"
# Prefer the container's own build; fall back to the separate development build.
exe=$AP/build/sitl/bin/$bin; [ -x "$exe" ] || exe=$HOME/.cache/typhon-dev/ardupilot/build/sitl/bin/$bin
[ -x "$exe" ] || { echo "$bin is not built" >&2; exit 1; }
podman start "$box" >/dev/null
exec podman exec -u "$USER" -w "$dir" "$box" "$exe" \
  --model "$model" --speedup "${SPEEDUP:-1}" -I "$inst" --sysid "${SYSID:-1}" \
  --defaults "$AP/Tools/autotest/$def" --home "${SITL_HOME:--35.363262,149.165237,584,353}"
