//! GTK4 slippy map widget with tile sources, a disk cache and overlays for a ground station.
//!
//! [`MapView`] is the widget. Positions are degrees, distances metres. The widget draws the plain data it is given and
//! reports what the user does as [`MapEvent`]s; it never changes the application's model.

pub mod cache;
mod draw;
mod engine;
pub mod geo;
pub mod geom;
pub mod hit;
pub mod overlay;
mod sched;
pub mod source;
pub mod tiles;
mod view;

pub use draw::Insets;
pub use engine::{PrefetchError, PrefetchProgress, TileStatus, DEFAULT_USER_AGENT};
pub use geo::{Bounds, LatLon, Px, PxRect, Viewport};
pub use overlay::{
    Color, Editable, Fence, FenceShape, MapItem, Mission, Overlays, RallyPoint, Survey, Traffic, TrafficThreat,
    UserPoint, Vehicle, VehicleKind, Waypoint, WaypointKind,
};
pub use source::{Attribution, MapboxStyle, PrefetchPolicy, Secret, SourceError, TileSource};
pub use view::{MapConfig, MapEvent, MapView, Modifiers, Tool};
