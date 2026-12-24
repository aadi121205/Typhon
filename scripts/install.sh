#!/bin/sh
# Installs Typhon for the current user (default ~/.local), or under PREFIX. Works in the source tree and in a release archive.
set -eu
cd "$(dirname "$0")/.."
PREFIX=${PREFIX:-$HOME/.local}
if [ -x bin/typhon-gui ]; then B=bin; else cargo build --release --locked -p typhon-gui -p typhon-cli; B=target/release; fi
install -Dm755 "$B/typhon" "$PREFIX/bin/typhon"
install -Dm755 "$B/typhon-gui" "$PREFIX/bin/typhon-gui"
install -Dm644 packaging/io.github.typhon.Gcs.desktop "$PREFIX/share/applications/io.github.typhon.Gcs.desktop"
install -Dm644 packaging/io.github.typhon.Gcs.svg "$PREFIX/share/icons/hicolor/scalable/apps/io.github.typhon.Gcs.svg"
echo "Installed to $PREFIX. Make sure $PREFIX/bin is in PATH."
[ -w /dev/null ] && id -nG | grep -qw dialout || echo "For USB flight controllers, add yourself to the dialout group: sudo usermod -aG dialout \$USER"
