# Typhon architecture

Linux-native ArduPilot ground station. Rust workspace, GTK4 + libadwaita GUI, full CLI. No web views, no async runtime
(threads and channels), blocking library calls; the GUI runs them off the main thread.

| Crate | Owns | Depends on |
|---|---|---|
| typhon-plan | `MissionItem`, geodesy, survey grids, plan file formats, statistics, terrain | - |
| typhon-core | links, multi-vehicle state, commands, params, mission transfer, log download, calibration, CAN tunnel, scripts, terrain server, follow-me, RTK base, simulator processes | plan, dronecan |
| typhon-logs | dataflash `.bin`/`.log` and `.tlog` parsing, series extraction, automatic analysis | - |
| typhon-dronecan | DroneCAN frames, transfers and messages; no I/O | - |
| typhon-firmware | firmware manifest, `.apj`, bootloader upload, parameter metadata, SiK radios | - |
| typhon-map | GTK4 slippy map widget, tile sources and cache, overlays | - |
| typhon-widgets | HUD, live plot, hold-to-confirm button, status chips, stylesheet | - |
| typhon-cli | `typhon` binary | all but GUI crates |
| typhon-gui | `typhon-gui` binary | all |

## Rules
- Angles at public APIs are degrees, distances metres, unless the name says otherwise (`_rad`, `_e7`).
- Unknown is `Option::None`, never 0 or NaN. The UI shows unknown values as a dash.
- Parsers take hostile input: no panics, no unbounded allocation, no indexing without a check.
- Widgets take plain values, never MAVLink types. They do no I/O on the main thread.
- Redraw only when something changed. Target 60 fps on integrated graphics while panning the map with live telemetry.
- Never put an API token in the source tree. Tokens live in `~/.config/typhon/config.toml` (mode 0600).
- HTTP requests use a configurable User-Agent (default `Typhon/0.1 (+https://github.com/aadi121205/Typhon)`) and carry no user data.
- Dangerous actions (arm, disarm in flight, reboot, motor test, erase, flash) need explicit confirmation in the GUI and
  `--yes` or a prompt in the CLI.

## Dark / light tokens
Dark: bg #14171a panel #1c2024 raised #262b30 line #363d44 text #eceff1 dim #a4adb5 accent #4aa3ff ok #4cc38a warn #f2b33d
danger #ff6b61 path #ffd447 guided #d68cff.
Light: bg #f4f5f6 panel #ffffff raised #e9ecee line #c6ccd1 text #14171a dim #525c65 accent #0b63c4 ok #13733f warn #8a5a00
danger #b3261e.

## GUI pages
`typhon-ui` holds `Ctx` (hub, config, selected vehicle, toasts, worker threads), helpers, the top bar and the window.
Each page crate exports `PAGES`; `typhon-gui` puts them together. `cargo run -p typhon-page-X --example app_X` runs one page
crate in the real window. `scripts/shot.sh OUT.png [options]` renders headlessly with a throwaway config
(`TYPHON_GUI=path/to/binary` picks another binary). `scripts/sitl.sh` starts simulators.

- React to telemetry with `ctx.on_state(widget, f)`; it only runs while the widget is on screen. Change a widget only when
  its value changed (`ui::set_text`).
- Never call `Vehicle`, file, network or parsing functions on the main thread: use `ctx.command`, `ctx.run`, `ctx.run_progress`.
- Say what happened and what to do next, in plain words. Show the vehicle's own reason for a refusal.
- Commands stay available when the link looks lost; the vehicle may still hear us.
- Arm, disarm in flight, takeoff, motor test: `HoldButton`. Reboot, erase, flash, overwrite: `ctx.confirm`.
