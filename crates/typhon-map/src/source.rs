//! Tile sources: URL building, attribution, provider limits. No GTK.

use crate::tiles::{TileId, MAX_TILE_ZOOM};
use std::fmt;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DAY: Duration = Duration::from_secs(86_400);

/// An access token. It is never shown by `Debug` and never written to disk.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into().trim().to_owned())
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// One piece of the attribution line, with the page that the provider wants it linked to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribution {
    pub text: String,
    pub url: Option<String>,
}

impl Attribution {
    pub fn new(text: impl Into<String>, url: Option<&str>) -> Self {
        Self { text: text.into(), url: url.map(str::to_owned) }
    }
}

/// Whether tiles may be downloaded ahead of viewing them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefetchPolicy {
    Forbidden(&'static str),
    Allowed { max_tiles: u64 },
}

#[derive(Clone, PartialEq, Eq)]
enum Kind {
    Http { template: String, token: Option<Secret>, subdomains: Vec<String> },
    Local { dir: PathBuf, tms: bool },
}

/// Where tiles come from. Build one with the constructors, then adjust it with the `with_*` methods.
#[derive(Clone, PartialEq, Eq)]
pub struct TileSource {
    id: String,
    name: String,
    kind: Kind,
    attribution: Vec<Attribution>,
    zooms: RangeInclusive<u8>,
    css_size: u32,
    /// Use a deeper zoom level on dense displays. Good for imagery; it would make the labels of a street map tiny.
    sharp_on_hidpi: bool,
    max_age: Duration,
    max_connections: usize,
    prefetch: PrefetchPolicy,
}

impl fmt::Debug for TileSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let place = match &self.kind {
            Kind::Http { template, .. } => self.redact(template),
            Kind::Local { dir, .. } => dir.display().to_string(),
        };
        f.debug_struct("TileSource").field("id", &self.id).field("place", &place).field("zooms", &self.zooms).finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapboxStyle {
    /// `satellite-v9`
    Satellite,
    /// `satellite-streets-v12`
    SatelliteStreets,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceError {
    /// The template is not an http(s) URL with `{z}`, `{x}` and `{y}` (or `{-y}`).
    BadTemplate(&'static str),
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let SourceError::BadTemplate(why) = self;
        write!(f, "invalid tile URL template: {why}")
    }
}

impl std::error::Error for SourceError {}

/// Provider rules that hold for a host no matter how the source was configured.
struct HostRules {
    max_connections: usize,
    no_prefetch: Option<&'static str>,
    ahead: bool,
}

fn host_rules(host: &str) -> HostRules {
    let is = |d: &str| host == d || host.strip_suffix(d).is_some_and(|h| h.ends_with('.'));
    if is("openstreetmap.org") {
        let why = "the OpenStreetMap tile usage policy forbids downloading tiles in bulk or for offline use";
        HostRules { max_connections: 2, no_prefetch: Some(why), ahead: false }
    } else if is("mapbox.com") {
        let why = "Mapbox allows offline downloads only through its mobile SDKs";
        HostRules { max_connections: 8, no_prefetch: Some(why), ahead: true }
    } else if is("arcgisonline.com") || is("arcgis.com") {
        let why = "Esri does not offer the World Imagery service for offline export";
        HostRules { max_connections: 6, no_prefetch: Some(why), ahead: true }
    } else {
        HostRules { max_connections: 16, no_prefetch: None, ahead: true }
    }
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    host.split(':').next().unwrap_or("")
}

impl TileSource {
    fn http(id: &str, name: &str, template: &str, attribution: Vec<Attribution>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind: Kind::Http { template: template.into(), token: None, subdomains: Vec::new() },
            attribution,
            zooms: 0..=19,
            css_size: 256,
            sharp_on_hidpi: true,
            max_age: 30 * DAY,
            max_connections: 6,
            prefetch: PrefetchPolicy::Allowed { max_tiles: 100_000 },
        }
    }

    /// The standard OpenStreetMap raster map. At most two connections, no prefetch.
    pub fn openstreetmap() -> Self {
        let attribution =
            vec![Attribution::new("\u{a9} OpenStreetMap contributors", Some("https://www.openstreetmap.org/copyright"))];
        let mut s = Self::http("osm", "OpenStreetMap", "https://tile.openstreetmap.org/{z}/{x}/{y}.png", attribution);
        s.max_age = 7 * DAY;
        s.sharp_on_hidpi = false;
        s
    }

    /// Mapbox imagery through the raster tile API.
    pub fn mapbox(style: MapboxStyle, token: Secret) -> Self {
        let (id, name, path) = match style {
            MapboxStyle::Satellite => ("mapbox-satellite", "Mapbox Satellite", "satellite-v9"),
            MapboxStyle::SatelliteStreets => {
                ("mapbox-satellite-streets", "Mapbox Satellite Streets", "satellite-streets-v12")
            }
        };
        let template =
            format!("https://api.mapbox.com/styles/v1/mapbox/{path}/tiles/512/{{z}}/{{x}}/{{y}}{{r}}?access_token={{token}}");
        let attribution = vec![
            Attribution::new("\u{a9} Mapbox", Some("https://www.mapbox.com/about/maps/")),
            Attribution::new("\u{a9} OpenStreetMap", Some("https://www.openstreetmap.org/copyright")),
            Attribution::new("\u{a9} Maxar", Some("https://www.maxar.com/")),
            Attribution::new("Improve this map", Some("https://www.mapbox.com/contribute/")),
        ];
        let mut s = Self::http(id, name, &template, attribution).with_token(token);
        s.css_size = 512;
        s.zooms = 0..=21;
        s
    }

    pub fn esri_world_imagery() -> Self {
        let attribution = vec![
            Attribution::new("Powered by Esri", Some("https://www.esri.com/")),
            Attribution::new("Esri, Maxar, Earthstar Geographics, and the GIS User Community", None),
        ];
        Self::http(
            "esri-world-imagery",
            "Esri World Imagery",
            "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}",
            attribution,
        )
    }

    /// A user-defined XYZ server. Placeholders: `{z}` `{x}` `{y}` `{-y}` (TMS row) `{s}` (subdomain a, b, c) `{r}`
    /// (`@2x` on dense displays) `{token}`.
    ///
    /// Provider rules still apply when the template points at a known host such as `tile.openstreetmap.org`.
    pub fn xyz(name: &str, template: &str, attribution: &str) -> Result<Self, SourceError> {
        let template = template.trim();
        if !(template.starts_with("https://") || template.starts_with("http://")) {
            return Err(SourceError::BadTemplate("it must start with http:// or https://"));
        }
        if !(template.contains("{z}") && template.contains("{x}")) {
            return Err(SourceError::BadTemplate("{z} and {x} are required"));
        }
        if !(template.contains("{y}") || template.contains("{-y}")) {
            return Err(SourceError::BadTemplate("{y} or {-y} is required"));
        }
        if host_of(template).is_empty() || template.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(SourceError::BadTemplate("it is not a valid URL"));
        }
        let attribution = if attribution.is_empty() { vec![] } else { vec![Attribution::new(attribution, None)] };
        let mut s = Self::http("", name, template, attribution);
        // The hash separates servers that share a name. Credentials are removed first.
        s.id = format!("xyz-{}-{:016x}", slug(name), fnv1a(s.redact(template).as_bytes()));
        if template.contains("{s}") {
            s = s.with_subdomains(["a", "b", "c"]);
        }
        Ok(s)
    }

    /// A directory with `z/x/y.png` (or jpg, jpeg, webp) files. `tms` means that rows count from the south.
    pub fn local(name: &str, dir: impl Into<PathBuf>, tms: bool) -> Self {
        let dir = dir.into();
        let mut s = Self::http("", name, "", vec![]);
        s.id = format!("local-{}-{:016x}", slug(name), fnv1a(dir.as_os_str().as_encoded_bytes()));
        s.kind = Kind::Local { dir, tms };
        s.prefetch = PrefetchPolicy::Forbidden("the tiles are already on this computer");
        s
    }

    pub fn with_token(mut self, token: Secret) -> Self {
        if let Kind::Http { token: t, .. } = &mut self.kind {
            *t = Some(token);
        }
        self
    }

    pub fn with_subdomains<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        if let Kind::Http { subdomains, .. } = &mut self.kind {
            *subdomains = names.into_iter().map(Into::into).collect();
        }
        self
    }

    pub fn with_zooms(mut self, zooms: RangeInclusive<u8>) -> Self {
        let end = (*zooms.end()).min(MAX_TILE_ZOOM);
        self.zooms = (*zooms.start()).min(end)..=end;
        self
    }

    /// Size in logical pixels at which a tile is shown: 256 (default) or 512.
    pub fn with_tile_size(mut self, css_size: u32) -> Self {
        self.css_size = css_size.clamp(64, 2048);
        self
    }

    pub fn with_sharp_on_hidpi(mut self, on: bool) -> Self {
        self.sharp_on_hidpi = on;
        self
    }

    pub fn with_max_age(mut self, age: Duration) -> Self {
        self.max_age = age;
        self
    }

    pub fn with_max_connections(mut self, n: usize) -> Self {
        self.max_connections = n.max(1);
        self
    }

    pub fn with_prefetch(mut self, policy: PrefetchPolicy) -> Self {
        self.prefetch = policy;
        self
    }

    /// Stable identifier, safe as a directory name.
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn attribution(&self) -> &[Attribution] {
        &self.attribution
    }
    pub fn zooms(&self) -> RangeInclusive<u8> {
        self.zooms.clone()
    }
    pub fn tile_size(&self) -> u32 {
        self.css_size
    }
    pub fn max_age(&self) -> Duration {
        self.max_age
    }

    pub fn is_local(&self) -> bool {
        matches!(self.kind, Kind::Local { .. })
    }

    /// Host of the server, empty for local tiles.
    pub fn host(&self) -> &str {
        match &self.kind {
            Kind::Http { template, .. } => host_of(template),
            Kind::Local { .. } => "",
        }
    }

    /// Connections allowed at the same time, after provider rules.
    pub fn max_connections(&self) -> usize {
        self.max_connections.min(host_rules(self.host()).max_connections)
    }

    pub fn prefetch_policy(&self) -> PrefetchPolicy {
        match host_rules(self.host()).no_prefetch {
            Some(why) => PrefetchPolicy::Forbidden(why),
            None => self.prefetch,
        }
    }

    /// Whether the view may ask for tiles just outside of the visible area and for coarse previews.
    pub(crate) fn may_load_ahead(&self) -> bool {
        host_rules(self.host()).ahead
    }

    fn has_hidpi_variant(&self) -> bool {
        matches!(&self.kind, Kind::Http { template, .. } if template.contains("{r}"))
    }

    /// Scale to pass to [`crate::tiles::tile_level`].
    pub(crate) fn sharp_scale(&self, display_scale: f64) -> f64 {
        if self.sharp_on_hidpi && !self.has_hidpi_variant() {
            display_scale
        } else {
            1.0
        }
    }

    pub(crate) fn wants_hidpi_variant(&self, display_scale: f64) -> bool {
        display_scale > 1.01 && self.has_hidpi_variant()
    }

    /// Directory name in the disk cache.
    pub fn cache_dir_name(&self, hidpi: bool) -> String {
        if hidpi { format!("{}@2x", self.id) } else { self.id.clone() }
    }

    /// The request URL. It may contain the token: never log it, use [`TileSource::redact`].
    pub(crate) fn url(&self, t: TileId, hidpi: bool) -> Option<String> {
        let Kind::Http { template, token, subdomains } = &self.kind else { return None };
        let mut url = template.replace("{z}", &t.z.to_string()).replace("{x}", &t.x.to_string());
        url = url.replace("{y}", &t.y.to_string()).replace("{-y}", &flip_row(t).to_string());
        url = url.replace("{r}", if hidpi { "@2x" } else { "" });
        if !subdomains.is_empty() {
            let i = (t.x as usize).wrapping_add(t.y as usize) % subdomains.len();
            url = url.replace("{s}", &subdomains[i]);
        }
        Some(url.replace("{token}", token.as_ref().map_or("", |t| &t.0)))
    }

    /// Candidate files for a tile of a local source.
    pub(crate) fn local_files(&self, t: TileId) -> Vec<PathBuf> {
        let Kind::Local { dir, tms } = &self.kind else { return Vec::new() };
        let row = if *tms { flip_row(t) } else { t.y };
        let base: PathBuf = Path::new(dir).join(t.z.to_string()).join(t.x.to_string());
        ["png", "jpg", "jpeg", "webp"].iter().map(|ext| base.join(format!("{row}.{ext}"))).collect()
    }

    /// Removes the token and any credential-like query value from a text.
    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_owned();
        if let Kind::Http { token: Some(Secret(t)), .. } = &self.kind {
            if !t.is_empty() {
                out = out.replace(t.as_str(), "***");
            }
        }
        redact_query(&out)
    }
}

fn flip_row(t: TileId) -> u32 {
    (1u32 << t.z.min(MAX_TILE_ZOOM)).saturating_sub(1).saturating_sub(t.y)
}

fn redact_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(['?', '&']) {
        let (head, tail) = rest.split_at(i + 1);
        out.push_str(head);
        rest = tail;
        let end = tail.find(|c: char| c == '&' || c == '#' || c.is_whitespace() || c == '"').unwrap_or(tail.len());
        if let Some((key, value)) = tail[..end].split_once('=') {
            let k = key.to_ascii_lowercase();
            let sensitive = ["token", "key", "secret", "signature", "sig", "auth", "password"].iter().any(|s| k.contains(s));
            if sensitive && !value.starts_with('{') {
                out.push_str(key);
                out.push_str("=***");
                rest = &tail[end..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn slug(name: &str) -> String {
    let safe = name.chars().filter_map(|c| match c {
        c if c.is_ascii_alphanumeric() => Some(c.to_ascii_lowercase()),
        ' ' | '-' | '_' | '.' => Some('-'),
        _ => None,
    });
    safe.take(32).collect()
}

fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: TileId = TileId { z: 3, x: 5, y: 2 };

    #[test]
    fn urls() {
        assert_eq!(TileSource::openstreetmap().url(T, false).unwrap(), "https://tile.openstreetmap.org/3/5/2.png");
        assert!(TileSource::esri_world_imagery().url(T, false).unwrap().ends_with("/tile/3/2/5"));
        let m = TileSource::mapbox(MapboxStyle::Satellite, Secret::new("pk.abc"));
        assert_eq!(
            m.url(T, true).unwrap(),
            "https://api.mapbox.com/styles/v1/mapbox/satellite-v9/tiles/512/3/5/2@2x?access_token=pk.abc"
        );
        let x = TileSource::xyz("My maps", "https://{s}.example.org/{z}/{x}/{-y}.png", "me").unwrap();
        assert_eq!(x.url(T, false).unwrap(), "https://b.example.org/3/5/5.png");
    }

    #[test]
    fn token_never_leaks() {
        let m = TileSource::mapbox(MapboxStyle::SatelliteStreets, Secret::new("pk.abc"));
        let url = m.url(T, false).unwrap();
        assert!(!m.redact(&format!("error for {url} (timeout)")).contains("pk.abc"));
        assert!(!format!("{m:?} {:?}", Secret::new("pk.abc")).contains("pk.abc"));
        assert!(!m.id().contains("abc") && !m.cache_dir_name(true).contains("abc"));
        let a = TileSource::xyz("K", "https://t.example.org/{z}/{x}/{y}?apikey=one&v=1", "").unwrap();
        let b = TileSource::xyz("K", "https://t.example.org/{z}/{x}/{y}?apikey=two&v=1", "").unwrap();
        assert_eq!(a.id(), b.id());
        assert!(!format!("{a:?}").contains("one"));
        assert_eq!(redact_query("x?a=1&key=2&b=3"), "x?a=1&key=***&b=3");
    }

    #[test]
    fn provider_rules_hold_for_custom_templates() {
        let s = TileSource::xyz("sneaky", "https://a.tile.openstreetmap.org/{z}/{x}/{y}.png", "")
            .unwrap()
            .with_max_connections(50)
            .with_prefetch(PrefetchPolicy::Allowed { max_tiles: u64::MAX });
        assert_eq!(s.max_connections(), 2);
        assert!(matches!(s.prefetch_policy(), PrefetchPolicy::Forbidden(_)));
        assert!(!s.may_load_ahead());
        let ok = TileSource::xyz("own", "http://localhost:8080/{z}/{x}/{y}.png", "").unwrap();
        assert!(matches!(ok.prefetch_policy(), PrefetchPolicy::Allowed { .. }));
        assert_eq!(host_of("https://user:pw@tile.openstreetmap.org:443/x"), "tile.openstreetmap.org");
    }

    #[test]
    fn bad_templates() {
        for t in ["ftp://x/{z}/{x}/{y}", "https://x/{z}/{x}", "https:///{z}/{x}/{y}", "https://x/{z}/{x}/{y} b", ""] {
            assert!(TileSource::xyz("n", t, "").is_err(), "{t}");
        }
    }

    #[test]
    fn ids_are_safe_directory_names() {
        let s = TileSource::xyz("../../etc/pass wd\u{e9}", "https://x.org/{z}/{x}/{y}", "").unwrap();
        assert!(s.id().chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') && !s.id().contains(".."));
        let l = TileSource::local("mine", "/data/tiles", true);
        assert_eq!(l.local_files(T)[0], Path::new("/data/tiles/3/5/5.png"));
    }
}
