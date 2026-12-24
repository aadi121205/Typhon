#!/bin/bash
# Builds dist/: a .tar.gz, a .deb for this distribution, and SHA256SUMS.
set -euo pipefail
cd "$(dirname "$0")/.."
V=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1); N=typhon-$V-linux-x86_64
# Keep the builder's home directory out of the binaries.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PWD=typhon --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$HOME=home"
cargo build --release --locked -p typhon-gui -p typhon-cli
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT; mkdir -p dist
# Archive
mkdir -p "$W/$N/bin" "$W/$N/scripts"; install -s target/release/typhon target/release/typhon-gui "$W/$N/bin/"
cp -r packaging README.md LICENSE "$W/$N/"; cp scripts/install.sh "$W/$N/scripts/"
tar -C "$W" --owner=0 --group=0 --numeric-owner -czf "dist/$N.tar.gz" "$N"
# Debian package
R=$W/deb; PREFIX=$R/usr; for b in typhon typhon-gui; do install -Dm755 "$W/$N/bin/$b" "$PREFIX/bin/$b"; done
install -Dm644 packaging/io.github.typhon.Gcs.desktop -t "$PREFIX/share/applications"; install -Dm644 packaging/io.github.typhon.Gcs.svg -t "$PREFIX/share/icons/hicolor/scalable/apps"
install -Dm644 LICENSE "$PREFIX/share/doc/typhon-gcs/copyright"
mkdir -p "$W/debian" "$R/DEBIAN"; printf 'Source: typhon\n\nPackage: typhon\nArchitecture: amd64\n' > "$W/debian/control"
D=$(cd "$W" && dpkg-shlibdeps -O deb/usr/bin/typhon deb/usr/bin/typhon-gui 2>/dev/null | sed -n 's/^shlibs:Depends=//p')
[ -n "$D" ] || { echo "could not determine library dependencies" >&2; exit 1; }
cat > "$R/DEBIAN/control" <<C
Package: typhon-gcs
Version: $V
Architecture: amd64
Maintainer: Typhon developers <noreply@github.com>
Depends: $D
Recommends: gstreamer1.0-plugins-good, gstreamer1.0-libav, speech-dispatcher
Section: science
Priority: optional
Description: Ground control station for ArduPilot
 GTK4 application and command line tool to fly, plan, set up and
 analyse ArduPilot vehicles over MAVLink.
C
dpkg-deb --root-owner-group -Zxz -b "$R" "dist/typhon-gcs_${V}_amd64.deb" >/dev/null
(cd dist && sha256sum "$N.tar.gz" "typhon-gcs_${V}_amd64.deb" > SHA256SUMS); ls -lh dist
