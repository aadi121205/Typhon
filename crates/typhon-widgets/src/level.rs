/// Severity of a value. Always drawn with a distinct shape as well as a colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Level {
    /// No information. Drawn as a hollow ring with a dash.
    #[default]
    Unknown,
    /// Healthy. Drawn as a tick in a disc.
    Ok,
    /// Needs attention. Drawn as a triangle.
    Warn,
    /// Act now. Drawn as a cross in a square.
    Danger,
}

impl Level {
    pub const ALL: [Level; 4] = [Level::Unknown, Level::Ok, Level::Warn, Level::Danger];

    /// The stylesheet class for this level.
    pub fn css_class(self) -> &'static str {
        match self {
            Level::Unknown => "dim",
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Danger => "danger",
        }
    }

    /// A word for assistive technology.
    pub fn describe(self) -> &'static str {
        match self {
            Level::Unknown => "unknown",
            Level::Ok => "normal",
            Level::Warn => "warning",
            Level::Danger => "critical",
        }
    }
}
