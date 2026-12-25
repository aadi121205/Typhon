//! `~/.config/typhon/config.toml`, shared by the CLI and the GUI. May hold tokens, so it is written with mode 0600.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Default and recent connections, newest first.
    pub connections: Vec<String>,
    pub auto_connect: bool,
    pub gcs_sysid: u8,
    /// Telemetry rate in percent of normal; lower it for slow radios.
    pub rate_percent: u32,
    pub record_tlogs: bool,
    /// "system", "dark" or "light".
    pub theme: String,
    pub map_source: String,
    pub map_url_template: String,
    pub mapbox_token: String,
    pub user_agent: String,
    pub offline: bool,
    pub takeoff_alt: f32,
    pub speech: bool,
    pub forward: Vec<String>,
    pub ntrip: NtripSettings,
    /// Settings owned by one page, keyed `page.name`.
    pub extra: std::collections::BTreeMap<String, String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct NtripSettings { pub host: String, pub port: u16, pub mountpoint: String, pub user: String, pub password: String }

impl Default for Config {
    fn default() -> Self { Self { connections: vec!["udp:14550".into()], auto_connect: false, gcs_sysid: 255, rate_percent: 100, record_tlogs: true, theme: "system".into(), map_source: "osm".into(), map_url_template: String::new(), mapbox_token: String::new(), user_agent: typhon_plan::USER_AGENT.into(), offline: false, takeoff_alt: 10.0, speech: false, forward: vec![], ntrip: NtripSettings { port: 2101, ..Default::default() }, extra: Default::default() } }
}
pub fn path() -> PathBuf {
    std::env::var_os("TYPHON_CONFIG").map(PathBuf::from).unwrap_or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")).join("typhon/config.toml"))
}
/// The name used up to 0.1.0. Config files saved it, so it is replaced when read.
const OLD_USER_AGENT: &str = "gcs-client/0.1";
fn parse(s: &str) -> Result<Config, toml::de::Error> {
    let mut c: Config = toml::from_str(s)?; if c.user_agent == OLD_USER_AGENT { c.user_agent = typhon_plan::USER_AGENT.into(); } Ok(c)
}
impl Config {
    /// A missing file gives the defaults; a broken one is an error, so it is never overwritten by accident.
    pub fn load() -> Result<Self, String> {
        match std::fs::read_to_string(path()) { Ok(s) => parse(&s).map_err(|e| format!("{}: {e}", path().display())), Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()), Err(e) => Err(format!("{}: {e}", path().display())) }
    }
    pub fn save(&self) -> Result<(), String> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let p = path(); let e = |e: std::io::Error| format!("{}: {e}", p.display()); if let Some(d) = p.parent() { std::fs::create_dir_all(d).map_err(e)?; }
        let t = p.with_extension("toml.new"); let _ = std::fs::remove_file(&t); let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&t).map_err(e)?;
        f.write_all(toml::to_string_pretty(self).map_err(|e| e.to_string())?.as_bytes()).map_err(e)?; std::fs::rename(&t, &p).map_err(e)
    }
    pub fn remember(&mut self, c: &str) { self.connections.retain(|x| x != c); self.connections.insert(0, c.into()); self.connections.truncate(10); }
}
#[cfg(test)]
mod tests {
    #[test] fn old_user_agent_is_replaced() { assert_eq!(super::parse("user_agent='gcs-client/0.1'").unwrap().user_agent, typhon_plan::USER_AGENT); assert_eq!(super::parse("user_agent='mine/2'").unwrap().user_agent, "mine/2"); }
    #[test] fn partial_file() { let c: super::Config = toml::from_str("theme='dark'\n[ntrip]\nhost='h'").unwrap(); assert_eq!((c.theme.as_str(), c.gcs_sysid, c.ntrip.host.as_str()), ("dark", 255, "h")); let t = toml::to_string_pretty(&c).unwrap(); assert_eq!(toml::from_str::<super::Config>(&t).unwrap(), c); } }
