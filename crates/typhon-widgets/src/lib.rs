//! Custom GTK4 widgets for the Typhon ground station.
//!
//! Everything here takes plain values (degrees, metres, seconds) and draws with `GtkSnapshot`. Unknown values are
//! `None` and are shown as a dash; stale values are greyed and tagged, never presented as current.
//!
//! Call [`style::install`] once after GTK is initialised.

mod attitude_cube;
mod compass_fit;
mod draw;
mod hold_button;
mod hud;
mod legend;
mod level;
mod live_plot;
mod log_plot;
pub mod math;
mod paint;
pub mod palette;
pub mod plotdata;
mod plotdraw;
mod radar;
mod servo_bars;
mod status_chip;
pub mod style;

pub use attitude_cube::{AttitudeCube, CalPose};
pub use compass_fit::CompassFit;
pub use hold_button::HoldButton;
pub use hud::{GpsFix, Hud, HudData, HudMessage, HudStale, HudUnits, LinkState, SpeedSource};
pub use level::Level;
pub use live_plot::{LivePlot, SeriesId, YRange};
pub use log_plot::{Axis, EventMarker, LogPlot, ModeBand};
pub use palette::Palette;
pub use plotdata::{LogSeries, SeriesError};
pub use radar::{Radar, RadarData, RadarPoint};
pub use servo_bars::{ServoBars, ServoChannel};
pub use status_chip::StatusChip;
