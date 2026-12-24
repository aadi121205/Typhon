# Typhon — UI & Interaction Design Specification

**Target:** Linux-native ArduPilot GCS (Copter, Plane, Rover).  
**Stack:** Rust, GTK4 4.22, libadwaita 1.9; custom instruments, maps, and plots via `GtkSnapshot`/Cairo. No web views, no gradients, no drop-glows.  
**Environment:** 13–16" laptops outdoors in direct sun (Light) and indoors at night (Dark); mouse, touchpad, or gloved single-hand input.

---

## 1. Color Tokens & CSS Classes

Flat matte surfaces separated by `1px solid` borders (`line`). Contrast minimum: 7:1 for telemetry values, 4.5:1 for labels.

| Token | Dark (Night) | Light (Sun) | Usage |
|---|---|---|---|
| `bg` | `#14171a` | `#f4f5f6` | Window canvas, empty areas |
| `panel` | `#1c2024` | `#ffffff` | Sidebars, cards, tables, top bar |
| `raised` | `#262b30` | `#e9ecee` | Inputs, buttons, table headers, chips |
| `line` | `#363d44` | `#c6ccd1` | 1px hairlines, dividers, borders |
| `text` | `#eceff1` | `#14171a` | Primary text and telemetry digits |
| `dim` | `#a4adb5` | `#525c65` | Secondary labels, units, inactive icons |
| `accent` | `#4aa3ff` | `#0b63c4` | Focus ring, active nav, selection |
| `ok` | `#4cc38a` | `#13733f` | Healthy link, GPS lock, EKF ready, armed-safe |
| `warn` | `#f2b33d` | `#8a5a00` | Prearm advisory, low battery, degraded link |
| `danger` | `#ff6b61` | `#b3261e` | Failsafe, EKF fail, arm/disarm, link lost |
| `path` | `#ffd447` | `#ffd447` | Mission legs (dark `#14171a` casing on light maps) |
| `guided` | `#d68cff` | `#d68cff` | Guided target & vector (dark casing on light maps) |

### Required GTK CSS Classes

- **Chrome & containers:** `.topbar`, `.nav-rail`, `.panel`, `.map-overlay`, `.mission-table`, `.message-list`, `.staged-bar`, `.empty-state`
- **Status chips & semantics:** `.status-chip` combined with `.ok`, `.warn`, `.danger`, `.dim`; `.link-lost` (topbar + telemetry freeze banner)
- **Instruments:** `.instrument-value`, `.instrument-label`
- **Controls:** `.action-button`, `.hold-button`, `.danger-action`
- **Messages & diffs:** `.severity-error`, `.severity-warning`, `.severity-info`, `.param-changed`

---

## 2. Type Scale & Spacing

- **UI sans:** System sans (`Inter` / `Cantarell` / `Adwaita Sans`).
- **Telemetry & tables:** System monospace (`JetBrains Mono` / `Adwaita Mono`) with `font-variant-numeric: tabular-nums` enforced on all live readouts, tapes, and tables.

| Role / Class | Size | Weight | Line Height | Notes |
|---|---|---|---|---|
| `.instrument-value` (primary) | `22px` | 600 | `26px` | Tabular mono; Fly readout grid |
| `.instrument-value` (compact) | `16px` | 600 | `20px` | Top bar chips, HUD tapes |
| `.instrument-label` | `11px` | 600 | `14px` | Uppercase, `+0.4px` tracking, `dim` |
| View title / section heading | `16px` / `14px` | 600 | `22px` / `20px` | Setup, Tune, Plan headers |
| Body / table cell / `.action-button` | `13px` | 400 / 600 | `18px` | Default UI & parameter rows |
| Dense metadata / `.message-list` | `12px` | 400 | `16px` | Timestamps, units, axis ticks |
| HUD micro-tick labels | `11px` | 600 | `12px` | Pitch/heading tape numbers |

### Spacing, Radii & Hit Targets

- **Base grid:** `4px` (`4`, `8`, `12`, `16`, `20`, `24px`).
- **Panel padding:** `8px` at `1280×720`, `12px` at `1920×1080`.
- **Element gap:** `6px` dense groups, `8px` button groups, `12px` sections.
- **Border radius:** `4px` buttons/inputs/chips, `6px` floating `.map-overlay` cards, `0px` docked panes.
- **Border & focus:** `1px solid line`; keyboard focus ring `2px solid accent` with `1px` offset.
- **Glove-safe targets:** Minimum `36×36px` interactive controls (`40px` height for `.action-button`, `.hold-button`, `.danger-action`). Minimum `8px` gap between adjacent flight-action buttons; `16px` gap before any `.danger-action`.

---

## 3. Persistent Chrome

### Top Bar (`.topbar`)

- **Height:** `44px` (`1280×720`), `48px` (`1920×1080`); `1px` bottom border (`line`).
- **Left to right (`6px` chip gap, `8px` horizontal padding):**
  1. **Connect control:** Split button (`140px` / `164px` wide, `32px` tall) — Port/UDP/TCP picker + `Connect` / `Disconnect`.
  2. **Link quality (`.status-chip`):** RSSI/packet `%` + heartbeat age (`e.g. 98%`). `.ok` ≥90%, `.warn` 70–89%, `.danger` <70% or stale.
  3. **Flight mode (`.status-chip`):** Clickable dropdown showing current mode (`LOITER`, `AUTO`, `FBWA`, `HOLD`); `min-width: 104px`.
  4. **Armed state (`.status-chip`):** `DISARMED` (`.dim`) or `ARMED` (solid `danger` fill, `#14171a` bold text on dark / `#ffffff` on light). Clicking opens Arm/Disarm action popover.
  5. **Flexible spacer** (`expand`).
  6. **Battery (`.status-chip`):** Voltage, current, remaining `%` (`22.4V · 14.2A · 74%`; at `1280×720` drops current to `22.4V · 74%`). `.warn` ≤25%, `.danger` ≤15% or failsafe.
  7. **GPS (`.status-chip`):** Fix + sat count + HDOP (`3D · 16 · 0.7`). `.ok` ≥3D+8 sats, `.warn` <8 or HDOP >1.5, `.danger` No Fix.
  8. **EKF / PreArm (`.status-chip`):** `EKF OK` (`.ok`), `PREARM` (`.warn`), or `EKF FAIL` (`.danger`). Click opens popover listing exact ArduPilot prearm failure strings and EKF variance bars.
  9. **Theme toggle button:** `32×32px` icon button (Dark / Light sun-mode instant switch).

### Left Navigation Rail (`.nav-rail`)

- **Width:** `56px` at `1280×720` (icon `20px` + tooltip), `72px` at `1920×1080` (icon `20px` + `11px` label). `1px` right border (`line`).
- **Remaining content area:** `1224 × 676px` (`1280×720`) and `1848 × 1032px` (`1920×1080`).
- **Items (top-aligned, `48px` / `56px` tall each):** `Fly`, `Plan`, `Setup`, `Tune`, `Params`, `Logs`, `Inspect`. Active item has `3px` left `accent` bar and `raised` fill.

---

## 4. Per-View Layout & Behaviour

### 4.1 Fly
| Region | `1280×720` (`1224×676`) | `1920×1080` (`1848×1032`) | Behaviour |
|---|---|---|---|
| Left `.panel` | `340 × 676px` | `420 × 1032px` | Fixed width, vertical stack with `1px` dividers |
| — HUD widget | `340 × 216px` | `420 × 280px` | 60 Hz `GtkSnapshot` PFD (Section 5) |
| — Telemetry grid | `340 × 124px` (2×3) | `420 × 168px` (3×3) | `.instrument-value` + `.instrument-label`; Alt(Rel), GndSpd, Dist Home, AirSpd/Climb, WP Dist, Flight Time (+ Bat mAh, Yaw, Throttle at 1080p) |
| — Action dock | `340 × 152px` | `420 × 196px` | 2-column grid of `40px` buttons: Arm/Disarm (`.hold-button` / `.danger-action`), Takeoff / Auto, RTL, Loiter/Hold, Land/Brake |
| — `.message-list` | `340 × 184px` | `420 × 388px` | Scrollable `STATUSTEXT` log; newest top; left `3px` bar per `.severity-error` / `.severity-warning` / `.severity-info` |
| Map canvas | `884 × 676px` | `1428 × 1032px` | Cairo tiled/cached map; pan/zoom, right-click Guided menu |

**Map overlays (`.map-overlay`):** `8px` inset from map edges, `panel` background at `92%` alpha, `1px solid line`. Top-right: vertical stack of `36×36px` buttons (Center Vehicle, Follow Toggle, Map Source, Clear Track). Bottom-left: `28px` pill with scale bar + cursor `Lat / Lon / MSL`.

### 4.2 Plan
- **Top sub-toolbar (`40px` height):** Left segmented tabs (`Mission`, `Fence`, `Rally`, `Survey`); right actions (`Read`, `Write`, `Verify`, `Load`, `Save`, `Clear`).
- **Remaining height:** `636px` (`720p`) / `992px` (`1080p`).
- **At `1280×720`:** Map left (`744 × 636px`), right `.panel` (`480 × 636px`) split vertically into `.mission-table` (`376px`, `34px` rows: `#`, Cmd, Alt, Frame, Param, Delete) and selected-item inspector / Survey settings (`260px`). Elevation profile drawer collapsed by default (toggleable `120px` bottom map overlay).
- **At `1920×1080`:** Map left (`1248 × 992px`) with `160px` bottom elevation profile open by default (`1248 × 832px` map above); right `.panel` (`600 × 992px`) split into `.mission-table` (`612px`) and item/survey editor (`380px`).
- **Survey tool:** Polygon draw on map → auto-generates transects with angle, spacing, altitude, overshoot, and camera trigger spacing (`DO_SET_CAM_TRIGG_DIST`). Unwritten edits show a `.warn` indicator on `Write`.

### 4.3 Setup
- **Left sub-nav `.panel`:** `200px` (`720p`) / `240px` (`1080p`), `40px` rows with completion status dot (`.ok`/`.warn`/`.dim`): `Firmware`, `Frame`, `Accel Cal`, `Compass Cal`, `Radio Cal`, `Flight Modes`, `Failsafe`, `Battery`, `Motor Test`, `Servo Output`.
- **Detail pane:** `1024px` (`720p`) / `1608px` (`1080p`), scrollable, content centered `max-width: 880px`, `20px`/`28px` padding.
- **Custom widgets:** Cairo 16-channel PWM bar meters (`18px` tall, min/trim/max ticks) for Radio & Servo Output; 6-position orientation indicator for Accel Cal; sphere coverage plot for Compass Cal.
- **Motor Test safety:** Disabled while armed; requires explicit "Props Removed" checkbox + `.hold-button` (`0.5s` press-and-hold; immediate stop on release or focus loss).

### 4.4 Tune
- **Left PID `.panel`:** `360px` (`720p`) / `420px` (`1080p`). Top axis tabs (`Roll`, `Pitch`, `Yaw`, `Alt`, `Pos`; Rover shows `Steer`, `Speed`). Compact form rows (`36px` tall): parameter label, step spinbox, reset icon; edited fields carry `.param-changed`. Bottom `.staged-bar` (`48px`) with `Apply` and `Revert`.
- **Right live plot canvas:** `864 × 676px` (`720p`) / `1428 × 1032px` (`1080p`). Top `32px` bar: window selector (`5s` / `10s` / `30s`), `Pause`, `Step Marker`, trace toggles. Below: two equal-height synchronized Cairo charts (`Desired` vs `Achieved`, and `P / I / D` components or `Output`), `24px` shared X-axis ruler.

### 4.5 Parameters
- **Full-width layout (`1224px` / `1848px`).**
- **Top filter bar (`48px`):** Search box (`300px`/`400px`, instant substring match on name + description), Group filter dropdown, `Modified Only` toggle, `Refresh`, `Load`, `Save`, `Compare File`.
- **Table:** `34px` rows (`Name`, `Value` inline editable, `Unit`, `Range`, `Description`). Edited rows receive `.param-changed` (`3px` left `accent` border + tinted `raised` fill).
- **Detail/doc sidebar:** Hidden at `1280×720` (inline row expansion on click); docked `360px` right `.panel` at `1920×1080` showing full ArduPilot metadata, bitmask checkboxes, and reboot-required flag.
- **Bottom `.staged-bar` (`52px`):** Visible when staged count > 0. Displays count, `Review Diff` (modal table of `Param | Old | New | Reboot?`), `Discard All`, and `Write Staged`.

### 4.6 Logs
- **Left sidebar `.panel`:** `260px` (`720p`) / `320px` (`1080p`). Top `40%`: onboard DataFlash table (`ID`, `Size`, `Date`, `Download`, `Open Local`). Bottom `60%`: segmented switch between `Signals` (searchable message/field tree) and `Auto Analysis` (pass/warn/fail rows for vibration, clipping, EKF, compass, brownout, GPS).
- **Right workspace:** `964px` (`720p`) / `1528px` (`1080p`). Top `36px` toolbar (`Zoom Fit`, `Add Pane`, `Sync Map`, `Export CSV`). Main Cairo multi-pane plotter (1–4 stacked synchronized panes, scrub cursor with exact readout tooltip). Clicking an Auto Analysis finding jumps and zooms plots to that timestamp. At `1920×1080`, `Sync Map` opens a `360px` right track map; at `1280×720` it toggles a `240px` bottom split.

### 4.7 Inspect
- **Top bar (`36px`):** View switcher (`MAVLink`, `Console`, `Split`) + filter input + `Pause`. Defaults to tabbed (`MAVLink`) at `1280×720` and `Split` (`55%` Inspector / `45%` Console) at `1920×1080`.
- **MAVLink Inspector:** Left message list (`280px` / `340px`: Msg Name, `Hz`, Count) + right field table (`Field`, `Value`, `Type`, inline `Plot` button pushing field to a `160px` bottom mini-strip).
- **Console:** Monospace `13px` stream (`STATUSTEXT` + MAVLink shell/NSH) colored via `.severity-error`, `.severity-warning`, `.severity-info`, with `36px` bottom command entry + history (`Up`/`Down`).

---

## 5. HUD Geometry & Tape Layout

Rendered via `GtkSnapshot`/Cairo at `340 × 216px` (`720p`) or `420 × 280px` (`1080p`). Crisp 1px/2px flat strokes; no gradients.

| Element | `340×216` Spec | `420×280` Spec | Visual Rules |
|---|---|---|---|
| Artificial horizon | Full canvas behind tapes | Full canvas behind tapes | Sky `#243447` (dark) / `#7fa6cc` (light); Ground `#3b3228` (dark) / `#9c856b` (light); Horizon line `2px` `#ffffff` |
| Heading tape (top) | `24px` tall, full inner width | `28px` tall, full inner width | `panel` @ 85% alpha, `1px line` bottom; ticks every `5°`, labels every `15°`, cardinal `N/E/S/W`; center readout box `44×20px` |
| Speed tape (left) | `52px` wide, `y: 24..196` | `60px` wide, `y: 28..256` | `panel` @ 85% alpha; Groundspeed (Copter/Rover) or Airspeed (Plane, GS sub-label below); pointer readout box `48×24px` (`14px`/`16px` bold mono) |
| Altitude tape (right) | `56px` wide, `y: 24..196` | `64px` wide, `y: 28..256` | Relative Alt (`m`); `1px` ticks every `1m` or `5m` adaptive; pointer readout box `52×24px`; `6px` vertical climb-rate (VSI) bar on outer right edge (`ok` up, `warn` >5 m/s down) |
| Pitch ladder | Center `130px` wide | Center `170px` wide | Clipped inside tapes; `5°` minor (`24px`), `10°` major (`48px`) with end hooks & degree numerals; negative pitch dashed `4px/3px` |
| Roll arc | Radius `68px` centered | Radius `92px` centered | Top ±60° arc; ticks at `0, ±10, ±20, ±30, ±45, ±60°`; fixed zenith triangle, moving bank pointer |
| Aircraft datum | Center `40px` wingspan | Center `52px` wingspan | `2.5px` `#ffd447` gull-wing with `1px #14171a` outline; flight-path vector circle (`10px`) when groundspeed > 1.5 m/s |
| Bottom status strip | `20px` tall | `24px` tall | Mode (left), Armed/PreArm alert (center), Groundspeed/Throttle (right) |

---

## 6. Map Symbology

All vector symbols include a `1.5px` high-contrast casing (`#14171a` on light/satellite maps, `#ffffff` on dark vector maps only where contrast < 4.5:1) to remain legible over bright orthoimagery.

| Symbol | Geometry & Size | Color & Stroke | Label / State |
|---|---|---|---|
| **Vehicle** | Copter: `28px` quad-X silhouette + heading arrow; Plane: `30px` delta-wing; Rover: `24×16px` chassis + arrow | Fill `accent` (disarmed) or `danger` (armed); `2px` casing | Optional `40px` heading vector (`1.5px` dashed `accent`); breadcrumb trail `2px` `accent` @ 65% alpha |
| **Home** | `22px` filled circle with white house/H glyph | Fill `ok`, `2px` casing | Label `H` + MSL alt on hover |
| **Waypoints** | `24px` circle (selected: `28px` with `2px accent` ring); TakeOff `↑`, Land `↓`, RTL `⌂`, Loiter `⟳` | Fill `panel`, `2.5px` `path` border; active target filled `path` with `#14171a` index | Centered `11px` bold sequence number; optional alt badge (`+40m`) at zoom ≥15 |
| **Mission path** | Polyline connecting WPs + `8px` directional chevrons every `80px` | `3px` `path` (`#ffd447`) over `5px #14171a` casing | Active leg solid; completed legs `50%` alpha |
| **Fence** | Polygon or circle boundary | Inclusion: `2.5px` `ok` dashed `8px/4px`; Exclusion: `2.5px` `danger` solid + `12%` hatch fill | Breach flashes fence `danger` at `2Hz` |
| **Rally** | `22px` diamond (`45°` rotated square) | Fill `warn`, `2px` casing | Centered `R1`, `R2` in `#14171a` |
| **Guided target** | `20px` crosshair + `10px` inner ring + dashed vector from vehicle | `2.5px` `guided` (`#d68cff`) over `4.5px #14171a` casing | Live alt + distance tag (`45m · 120m`) |

---

## 7. Critical Interaction Rules

No single accidental click or stray keystroke may change propulsion or terminate flight.

| Action | Control & Preconditions | Confirmation / Gesture | Abort & Feedback |
|---|---|---|---|
| **Arm** | `.hold-button` + `.danger-action` in Fly dock or top bar. Blocked with tooltip if PreArm fails (unless user explicitly checks "Force Arm" inside popover). | Press-and-hold `1.5s`; linear left-to-right progress fill inside button (`danger` tint). | Releasing early cancels cleanly. Sends `MAV_CMD_COMPONENT_ARM_DISARM(1)`; shows pending spinner up to `3s` then `COMMAND_ACK` result. |
| **Disarm (on ground)** | `.hold-button` when `landed_state == ON_GROUND` or Rover speed `< 0.5 m/s`. | Press-and-hold `1.0s`. | Sends normal disarm (`param2 = 0`). |
| **Disarm in flight (Emergency)** | Hidden from one-click dock; reachable via Armed chip popover -> `Emergency Disarm`. | Modal dialog (`400px` wide) stating vehicle is airborne, requiring checkbox `"Cut motors in flight"` + `2.0s` `.hold-button` `.danger-action`. | Sends `MAV_CMD_COMPONENT_ARM_DISARM(0, 21196)`. Logged as `.severity-error`. |
| **Mode change** | Top bar mode chip dropdown or Fly quick-mode buttons (`LOITER`, `AUTO`, `HOLD`). | Single click for safe hold modes (`LOITER`, `ALT_HOLD`, `FBWA`, `HOLD`); `0.8s` `.hold-button` for `AUTO` while armed. | Mode chip shows pending outline until `HEARTBEAT` confirms new `custom_mode` (timeout `3s` → `.severity-warning`). |
| **Takeoff** | Fly action dock (Copter/VTOL/Plane; hidden for Rover). Enabled only when `ARMED` + `GUIDED` (or prompts auto-switch to `GUIDED`). | Popover with numeric altitude spinner (default `10m` Copter / `30m` Plane, remembers last) + `1.0s` `.hold-button` `Takeoff`. | Sends `MAV_CMD_NAV_TAKEOFF`; displays live climb progress in HUD strip. |
| **RTL** | Dedicated `.action-button` (`warn` border) in Fly dock. | `1.0s` `.hold-button` (instant single-click option **never** allowed while armed). Displays current `RTL_ALT` on button sublabel. | Switches to `RTL` (`SMART_RTL` if configured); immediate banner shows return altitude and home distance. |
| **Guided Go-To** | Right-click map in Fly view → `Fly Here` / `Drive Here`. | Inline `.map-overlay` confirmation card at click point (`240px` wide): target altitude spinner (omitted for Rover) + `Confirm` button (`Enter` / click). | Drops `.guided` crosshair, switches to `GUIDED` if confirmed, sends `SET_POSITION_TARGET_GLOBAL_INT`. Dragging crosshair requires re-confirm. |
| **Reboot Autopilot** | Setup header / Parameters reboot banner / Inspect menu. Blocked while `ARMED`. | Confirmation modal (`360px`) with `Cancel` (focused) and `Reboot`. | Sends `MAV_CMD_PREFLIGHT_REBOOT_SHUTDOWN(1)`, transitions UI to reconnecting state (`15s` grace before link-lost alert). |

---

## 8. Keyboard Shortcuts

All flight-critical shortcuts require a modifier (`Ctrl`/`Alt`) and never execute without their Section 7 hold or confirmation dialog. Shortcuts are suspended while a text input has focus (except `Escape` and `Ctrl+S`).

| Shortcut | Scope | Action |
|---|---|---|
| `Alt+1` .. `Alt+7` | Global | Switch views: `1` Fly, `2` Plan, `3` Setup, `4` Tune, `5` Params, `6` Logs, `7` Inspect |
| `Ctrl+Shift+T` | Global | Toggle Dark / Light (Sun) theme |
| `Ctrl+K` | Global | Focus Connect dialog (or Params search when in Params view) |
| `Escape` | Global | Cancel active drag/tool, close popover/modal, abort pending hold |
| `Space` | Fly / Plan | Center map on vehicle (Plan: fit mission bounds) |
| `+` / `-` | Fly / Plan / Logs | Zoom in / out |
| `Ctrl+M` | Fly | Open Flight Mode selector |
| `Ctrl+Shift+R` | Fly | Focus & open RTL hold confirmation |
| `Ctrl+Shift+L` | Fly | Switch to `LOITER` (Copter) / `HOLD` (Rover) / `LOITER` (Plane) |
| `Ctrl+S` / `Ctrl+W` | Plan / Params | Save local file / Open Write-to-Vehicle confirmation |
| `Ctrl+F` | Params / Inspect | Focus search filter |
| `Ctrl+Z` / `Ctrl+Shift+Z` | Plan | Undo / Redo waypoint edit |

---

## 9. Empty, Disconnected, Link-Lost & Error States

- **Disconnected (no active link):**
  - Top bar shows `Disconnected` (`.dim`) on Connect control; telemetry chips render `—` in `.dim`.
  - Fly HUD renders level neutral horizon (`0°/0°`) desaturated with centered `NO LINK` stamp (`14px` bold `.dim`); flight action buttons disabled.
  - Setup, Tune, Parameters (when no offline param file loaded), and Inspect display `.empty-state`: centered `360px` column (`48px` monochrome icon, `16px` title, `13px` dim explanation, primary `Connect Vehicle` or `Open Offline File` button). Plan and Logs remain fully usable offline.
- **Link-Lost (heartbeat timeout > `3.0s` while connected):**
  - Top bar adds `.link-lost` (`danger` `2px` bottom border + pulsing `1Hz` link chip `LINK LOST 04s`).
  - Fly map & HUD overlay a `32px` top `.link-lost` banner (`LINK LOST — LAST TELEMETRY 04s AGO`) without obscuring the vehicle's last known position.
  - All numeric `.instrument-value` cells freeze and dim to `60%` opacity with stale indicator; all vehicle-command controls disable except `Disconnect` and `Reconnect`. Auto-reconnect retries silently for serial/UDP until heartbeat resumes, restoring state without modal interruption.
- **Empty Views (connected, no data):**
  - Uses `.empty-state` with one concrete next action: e.g. Plan (`No mission items — Click map to add waypoint or Read from Vehicle`), Logs (`No onboard logs found — Open local .bin file`), Params filter (`No parameters match "<query>" — Clear filter`).
- **Command & PreArm Errors:**
  - Rejected MAVLink commands (`MAV_RESULT_DENIED` / `FAILED` / `TEMPORARILY_REJECTED`) emit a non-blocking `36px` toast (`top-right` of active view, `5s` auto-dismiss, `.severity-error` `3px` left stripe) AND persist in `.message-list` with timestamp and exact ArduPilot reason text.
  - Parameter write verification mismatch keeps the failed row highlighted `.param-changed` with a `danger` badge and offers one-click `Retry Failed`.
