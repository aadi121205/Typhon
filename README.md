# Typhon

A Linux-native ground control station for [ArduPilot](https://ardupilot.org), written in Rust with GTK4. It covers the everyday work of Mission Planner in a desktop app (`typhon-gui`) and a command line tool (`typhon`).

![Fly page](docs/screenshots/fly.png)

> **Early release.** Typhon has been tested against the ArduPilot simulator (Copter, Plane and Rover) and, reading only, with two real flight controllers over USB. It has not been tested on real aircraft. Flashing firmware has only been tested on a simulated bootloader. Keep an RC transmitter in hand, take propellers off for bench work, and keep another ground station available.

## What it does

| Page | Contents |
|---|---|
| **Fly** | HUD, live values, map, modes, arm, take off, go-to, RTL, land, messages, video, joystick, log replay, pre-flight checklist, own warnings, follow-me, obstacle radar, ESC telemetry |
| **Plan** | Missions, fences, rally points, camera surveys, elevation profile; reads and writes Mission Planner and QGroundControl files |
| **Setup** | Frame, radio, accelerometer, compass, modes, battery, failsafes, outputs, motor test, firmware, DroneCAN devices, OSD layout editor, Lua scripts, simulator, RTK (NTRIP or your own u-blox base), SiK radios (link test, presets, pairing, backup, encryption, firmware) |
| **Tune** | Gains with live plots |
| **Params** | Search, documentation, staged edits, compare, save and load |
| **Logs** | Download, plot and analyse dataflash logs; compass calibration from a flight, spectrogram and notch filter, step response, photo geotagging, Google Earth export, comparison, report |
| **Inspect** | Live MAVLink messages and rates |

| Plan | Setup | Tune (light) |
|---|---|---|
| ![Plan](docs/screenshots/plan.png) | ![Setup](docs/screenshots/setup.png) | ![Tune](docs/screenshots/tune-light.png) |

Dangerous actions need a press and hold. Connections: serial, UDP and TCP, with several vehicles at once, forwarding, NTRIP corrections and message signing. Typhon also sends terrain heights to vehicles that ask for them.

### Not tested yet

Real aircraft, changing settings on real hardware, complete accelerometer, radio and ESC calibration, AutoTune, live video, and joysticks. SiK radios, DroneCAN devices and the u-blox RTK base have only been tested against simulated hardware; follow-me only on a simulated copter. RFD900x radios cannot be updated with Typhon. Treat these with extra care and please report what you find.

## Install

Needs GTK 4.16 and libadwaita 1.7 or newer, and GStreamer. The prebuilt files are made on Ubuntu 26.04 and need a distribution at least that new; otherwise build from source.

### With apt

This also brings updates. The repository is shared with [amlite](https://github.com/aadi121205/amlite), so its key and source file carry that name.

```sh
sudo install -d -m 0755 /etc/apt/keyrings
sudo curl -fsSL https://repo.aadityabhatia.com/apt/amlite.gpg -o /etc/apt/keyrings/amlite.gpg
sudo tee /etc/apt/sources.list.d/amlite.sources >/dev/null <<'SRC'
Types: deb
URIs: https://repo.aadityabhatia.com/apt
Suites: stable
Components: main
Signed-By: /etc/apt/keyrings/amlite.gpg
SRC
sudo apt update && sudo apt install typhon-gcs
```

The key's fingerprint is `812D 2163 8D80 E985 BD04 3E99 5656 25AE 7750 2805`; check it with `gpg --show-keys /etc/apt/keyrings/amlite.gpg`.

### From a downloaded file

Download it from [Releases](https://github.com/aadi121205/Typhon/releases), then run

```sh
sudo apt install ./typhon-gcs_*_amd64.deb
```

or unpack the `.tar.gz` and run `scripts/install.sh` (installs to `~/.local`).

### From source

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libudev-dev libssl-dev
scripts/install.sh
```

For USB flight controllers, your user must be in the `dialout` group.

## Use

```sh
typhon-gui -c udp:14550
typhon -c /dev/ttyACM0:115200 status
typhon -c tcp:127.0.0.1:5760 takeoff 20 --arm
typhon param search compass
typhon sim start copter            # a simulated vehicle on this computer
typhon radio info                  # SiK radio on USB
typhon can list                    # DroneCAN devices
typhon log magfit flight.bin       # compass calibration from a log
typhon log --help
```

Connections are written `udp:14550`, `tcp:HOST:PORT`, `/dev/ttyACM0:115200`, `udpout:HOST:PORT` or `replay:FILE.tlog`.

Settings are in `~/.config/typhon/config.toml`. The map is OpenStreetMap by default; for Mapbox satellite imagery set `mapbox_token` to your own token and `map_source = "mapbox-satellite"`.

## Develop

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) describes the crates. `cargo test --workspace` runs the tests. `scripts/package.sh` builds the release files.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). Typhon is an independent project, not affiliated with ArduPilot or Mission Planner. Map data © OpenStreetMap contributors.
