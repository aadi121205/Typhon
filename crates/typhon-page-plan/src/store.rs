//! Plan files and the automatic copy of the working plan. No GTK.
use crate::model::{with_home, Content};
use crate::pattern::Settings;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use typhon_plan::commands::Vehicle;
use typhon_plan::fence::{self, FenceZone};
use typhon_plan::files::{self, Plan};
use typhon_plan::{LatLon, MissionItem, PlanKind};

/// The parts of a file that hold something, ready to take over.
pub struct Parts {
    pub mission: Option<Vec<MissionItem>>,
    pub fence: Option<Vec<FenceZone>>,
    pub rally: Option<Vec<MissionItem>>,
    pub shapes: Vec<Vec<LatLon>>,
    pub warnings: Vec<String>,
}

/// `whole`: the format can hold all three kinds, so a missing one means empty.
pub fn parts(plan: Plan, whole: bool) -> Result<Parts, String> {
    let fence = fence::from_items(&plan.fence).map_err(|e| format!("Fence: {e}"))?;
    let keep = |empty: bool| !empty || whole;
    Ok(Parts {
        fence: keep(fence.is_empty()).then_some(fence),
        rally: keep(plan.rally.is_empty()).then_some(plan.rally),
        mission: keep(plan.mission.is_empty()).then_some(plan.mission),
        shapes: plan.survey_shapes,
        warnings: plan.warnings,
    })
}

pub fn to_plan(c: &Content, vehicle: Vehicle, cruise_ms: f64) -> Plan {
    Plan {
        mission: c.mission.to_vec(),
        fence: c.items(PlanKind::Fence),
        rally: c.rally.to_vec(),
        vehicle: Some(vehicle),
        cruise_speed_ms: Some(cruise_ms),
        hover_speed_ms: Some(cruise_ms),
        ..Default::default()
    }
}

pub const EXTENSIONS: [(&str, &str); 6] = [
    ("plan", "Whole plan (QGroundControl)"), ("waypoints", "Waypoints (Mission Planner)"), ("fen", "Fence (Mission Planner)"),
    ("poly", "Survey area (Mission Planner)"), ("kml", "Google Earth"), ("gpx", "GPX"),
];

/// Saves in the format of the extension; without one, as a whole plan. Returns the path used, and what the format
/// left out.
pub fn save(path: &Path, plan: &Plan, shape: &[LatLon], kind: PlanKind) -> Result<(PathBuf, Option<String>), String> {
    let path = if path.extension().is_none() { path.with_extension("plan") } else { path.to_path_buf() };
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    if ext == "poly" {
        if shape.is_empty() {
            return Err("There is no survey area to save".into());
        }
        return files::save_text(&path, &files::to_poly(shape)).map(|_| (path, Some("only the survey area".into()))).map_err(|e| e.to_string());
    }
    let one_kind = matches!(ext.as_str(), "waypoints" | "txt" | "fen");
    let kind = if ext == "fen" { PlanKind::Fence } else { kind };
    if one_kind && kind != PlanKind::Mission && plan.items(kind).is_empty() {
        return Err(format!("There are no {} to save", if kind == PlanKind::Fence { "fence zones" } else { "rally points" }));
    }
    files::save_plan(&path, plan, kind).map_err(|e| e.to_string())?;
    let left_out = one_kind && [PlanKind::Mission, PlanKind::Fence, PlanKind::Rally].iter()
        .any(|k| *k != kind && plan.items(*k).len() > usize::from(*k == PlanKind::Mission));
    Ok((path, left_out.then(|| format!("only the {}", crate::model::kind_name(kind)))))
}

/// f32 as bits: JSON has no NaN.
#[derive(Serialize, Deserialize)]
struct Item(u8, u16, bool, [u32; 4], i32, i32, u32);
fn pack(l: &[MissionItem]) -> Vec<Item> {
    l.iter().map(|i| Item(i.frame, i.command, i.autocontinue, i.params.map(f32::to_bits), i.x, i.y, i.z.to_bits())).collect()
}
fn unpack(l: Vec<Item>) -> Vec<MissionItem> {
    let mut out: Vec<MissionItem> = l.into_iter().map(|Item(frame, command, autocontinue, p, x, y, z)| MissionItem {
        seq: 0, frame, command, current: false, autocontinue, params: p.map(f32::from_bits), x, y, z: f32::from_bits(z),
    }).collect();
    typhon_plan::renumber(&mut out, 0);
    out
}

#[derive(Serialize, Deserialize)]
struct Saved {
    mission: Vec<Item>,
    fence: Vec<FenceZone>,
    rally: Vec<Item>,
    shape: Vec<LatLon>,
    survey: Settings,
    file: Option<PathBuf>,
}

pub struct Recovered {
    pub content: Content,
    pub file: Option<PathBuf>,
    /// Seconds since 1970.
    pub time: u64,
    path: PathBuf,
}
impl Recovered {
    pub fn discard(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// One file per running program, so that two of them do not disturb each other.
#[derive(Clone)]
pub struct Autosave {
    dir: PathBuf,
}

impl Autosave {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
    /// `~/.local/share/typhon`
    pub fn default_dir() -> PathBuf {
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
        data.unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")).join("typhon")
    }
    fn own(&self) -> PathBuf {
        self.dir.join(format!("autosave-{}.json", std::process::id()))
    }
    pub fn write(&self, c: &Content, file: Option<&Path>) -> Result<(), String> {
        let s = Saved {
            mission: pack(&c.mission), fence: c.fence.to_vec(), rally: pack(&c.rally), shape: c.shape.to_vec(), survey: c.survey.clone(),
            file: file.map(Path::to_path_buf),
        };
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        files::save_text(&self.own(), &serde_json::to_string(&s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }
    pub fn clear(&self) {
        let _ = std::fs::remove_file(self.own());
    }
    /// The newest plan left behind by a program that no longer runs.
    pub fn find(&self) -> Option<Recovered> {
        let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&self.dir).ok()?.flatten().filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let pid: u32 = name.strip_prefix("autosave-")?.strip_suffix(".json")?.parse().ok()?;
            let running = pid != std::process::id() && Path::new(&format!("/proc/{pid}")).exists();
            (!running).then_some((e.metadata().ok()?.modified().ok()?, e.path()))
        }).collect();
        found.sort();
        found.into_iter().rev().find_map(|(time, path)| {
            let text = std::fs::read_to_string(&path).ok()?;
            let s: Saved = serde_json::from_str(&text).ok()?;
            let content = Content {
                mission: Arc::new(with_home(unpack(s.mission), None)), fence: Arc::new(s.fence), rally: Arc::new(unpack(s.rally)),
                shape: Arc::new(s.shape), survey: s.survey,
            };
            let time = time.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            (!content.is_empty() || !content.shape.is_empty()).then_some(Recovered { content, file: s.file, time, path })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{new_item, rally_point, same_items, Defaults, Doc};
    use typhon_plan::commands::*;

    fn doc() -> Doc {
        let mut d = Doc::default();
        let def = Defaults { altitude: 30.0, frame: AltitudeFrame::Terrain };
        let p = LatLon::new(-35.36, 149.16);
        let mut land = new_item(NAV_LAND, Some(p), def);
        land.params[3] = f32::NAN;
        d.insert_mission("x", 1, vec![new_item(NAV_WAYPOINT, Some(p), def), land]);
        let ring = vec![p, p.destination(0.0, 100.0), p.destination(90.0, 100.0)];
        d.replace("f", None, Some(vec![FenceZone::Polygon { inclusion: true, vertices: ring.clone() }]), Some(vec![rally_point(p, def)]));
        d.edit("s", None, |c, _| c.shape = Arc::new(ring));
        d
    }
    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("typhon-plan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn autosave_round_trip() {
        let d = doc();
        let a = Autosave::new(dir("auto"));
        assert!(a.find().is_none());
        a.write(d.content(), Some(Path::new("/x/y.plan"))).unwrap();
        // Pretend it came from a program that has ended.
        std::fs::rename(a.own(), a.dir.join("autosave-4294967294.json")).unwrap();
        let r = a.find().unwrap();
        assert!(same_items(&r.content.mission, d.mission()) && r.content.fence == d.content().fence && r.content.shape == d.content().shape);
        assert_eq!(r.file.as_deref(), Some(Path::new("/x/y.plan")));
        r.discard();
        assert!(a.find().is_none());
        std::fs::write(a.dir.join("autosave-4294967294.json"), "{broken").unwrap();
        assert!(a.find().is_none());
        // Of a program that still runs: not ours to offer.
        a.write(d.content(), None).unwrap();
        std::fs::rename(a.own(), a.dir.join("autosave-1.json")).unwrap();
        assert!(a.find().is_none());
    }

    #[test]
    fn every_format_saves_and_loads() {
        let d = doc();
        let plan = to_plan(d.content(), Vehicle::Copter, 5.0);
        let dir = dir("files");
        for (ext, _) in EXTENSIONS {
            let (path, _) = save(&dir.join(format!("a.{ext}")), &plan, &d.content().shape, PlanKind::Mission).unwrap_or_else(|e| panic!("{ext}: {e}"));
            if ext == "gpx" {
                continue;
            }
            match files::load(&path).unwrap_or_else(|e| panic!("{ext}: {e}")) {
                files::Loaded::Plan(p) => {
                    let p = parts(p, ext == "plan").unwrap();
                    assert!(p.mission.is_some() == (ext != "fen") && p.fence.is_some() == (ext != "waypoints"), "{ext}");
                }
                files::Loaded::Polygon(p) => assert_eq!((ext, p.len()), ("poly", 3)),
                files::Loaded::Shapes(s) => assert!(ext == "kml" && !s.is_empty()),
                files::Loaded::Params(_) => panic!("{ext}"),
            }
        }
        let (path, note) = save(&dir.join("noext"), &plan, &[], PlanKind::Rally).unwrap();
        assert!(path.ends_with("noext.plan") && note.is_none());
        let (_, note) = save(&dir.join("r.waypoints"), &plan, &[], PlanKind::Rally).unwrap();
        assert_eq!(note.as_deref(), Some("only the rally points"));
    }
}
