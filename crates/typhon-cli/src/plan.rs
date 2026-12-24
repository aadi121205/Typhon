use crate::{bar, out, s, Cx, Res};
use clap::{Args, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};
use typhon_core::{PlanKind, VehicleClass};
use typhon_plan::files::{self, Loaded, Plan};
use typhon_plan::survey::{Orientation, Start, Survey, CAMERAS};
use typhon_plan::validate::{validate_fence, validate_mission, Checks, Severity};
use typhon_plan::{commands, stats, LatLon, MissionItem};

#[derive(Clone, Copy, ValueEnum, PartialEq)]
pub enum Kind { Mission, Fence, Rally }
impl From<Kind> for PlanKind { fn from(k: Kind) -> Self { match k { Kind::Mission => PlanKind::Mission, Kind::Fence => PlanKind::Fence, Kind::Rally => PlanKind::Rally } } }
#[derive(Subcommand)]
pub enum Cmd {
    /// Save the vehicle's mission, fence or rally points (.waypoints, .plan, .kml, .gpx)
    Download { file: PathBuf, #[arg(short, long, default_value = "mission")] kind: Kind },
    /// Send a file to the vehicle. Item 0 of a mission is home
    Upload { file: PathBuf, #[arg(short, long, default_value = "mission")] kind: Kind, /// Send even if the checks find errors
        #[arg(long)] force: bool },
    /// Delete the mission, fence or rally points on the vehicle
    Clear { #[arg(default_value = "mission")] kind: Kind },
    /// Show a plan file: items, distance, time and problems
    Show { file: PathBuf, #[arg(long, default_value_t = 10.0)] speed: f64 },
    /// Convert between plan formats
    Convert { from: PathBuf, to: PathBuf, #[arg(short, long, default_value = "mission")] kind: Kind },
    /// Make a camera survey over a polygon (.poly, KML, GeoJSON)
    Survey(Box<SurveyArgs>),
    /// List known cameras
    Cameras,
}
#[derive(Args)]
pub struct SurveyArgs {
    polygon: PathBuf, /// Output file
    #[arg(short, long)] out: PathBuf,
    #[arg(long, default_value_t = 60.0)] altitude: f64, /// Part of a camera name, see `plan cameras`
    #[arg(long, default_value = "Mavic 3")] camera: String, /// Front overlap in percent
    #[arg(long, default_value_t = 75.0)] front: f64, /// Side overlap in percent
    #[arg(long, default_value_t = 65.0)] side: f64, /// Line bearing; chosen for the shortest flight when omitted
    #[arg(long)] angle: Option<f64>, #[arg(long, default_value_t = 0.0)] overshoot: f64, #[arg(long)] crosshatch: bool, #[arg(long)] portrait: bool, #[arg(long, default_value_t = 8.0)] speed: f64,
    /// Home as LAT,LON[,ALT]; the survey starts at the corner nearest to it
    #[arg(long, allow_hyphen_values = true)] home: Option<String>, /// Begin with a takeoff and end with RTL
    #[arg(long)] complete: bool,
}
pub fn load_plan(p: &Path) -> Result<Plan, String> {
    match files::load(p).map_err(|e| format!("{}: {e}", p.display()))? { Loaded::Plan(x) => { for w in &x.warnings { eprintln!("warning: {w}"); } Ok(x) } _ => Err(format!("{} holds no mission", p.display())) }
}
fn polygon(p: &Path) -> Result<Vec<LatLon>, String> {
    use typhon_plan::files::Geometry;
    match files::load(p).map_err(|e| format!("{}: {e}", p.display()))? {
        Loaded::Polygon(v) => Ok(v),
        Loaded::Shapes(v) => v.into_iter().find_map(|x| match x.geometry { Geometry::Polygon { outer, .. } => Some(outer.clone()), _ => None }).ok_or(format!("{} holds no polygon", p.display())),
        _ => Err(format!("{} holds no polygon", p.display())),
    }
}
fn check(v: Option<commands::Vehicle>, p: &Plan) -> bool {
    let mut bad = false; let mut all = vec![]; if !p.mission.is_empty() { all.extend(validate_mission(&p.mission, &Checks::new(v.unwrap_or(commands::Vehicle::Copter)))); } if !p.fence.is_empty() { all.extend(validate_fence(&p.fence)); }
    for i in all { bad |= i.severity == Severity::Error; out!("{:<8}{}{}", format!("{:?}", i.severity).to_lowercase(), i.item.map(|n| format!("item {n}: ")).unwrap_or_default(), i.message); } bad
}
pub fn vehicle_kind(c: VehicleClass) -> Option<commands::Vehicle> { match c { VehicleClass::Copter => Some(commands::Vehicle::Copter), VehicleClass::Plane => Some(commands::Vehicle::Plane), VehicleClass::Rover => Some(commands::Vehicle::Rover), VehicleClass::Sub => Some(commands::Vehicle::Sub), _ => None } }

pub fn run(cx: &Cx, c: Cmd) -> Res {
    match c {
        Cmd::Download { file, kind } => {
            if file.exists() { cx.confirm(&format!("{} exists. Replace it?", file.display()))?; }
            let v = cx.vehicle()?; let mut p = Plan { vehicle: vehicle_kind(v.state().map_err(s)?.class), ..Default::default() }; let items = v.download_plan(kind.into(), &mut bar("Download")).map_err(s)?; let n = items.len();
            match kind { Kind::Mission => p.mission = items, Kind::Fence => p.fence = items, Kind::Rally => p.rally = items } files::save_plan(&file, &p, kind.into()).map_err(s)?; out!("{}: {n} items", file.display());
        }
        Cmd::Upload { file, kind, force } => {
            let p = load_plan(&file)?; let items = p.items(kind.into()); if items.is_empty() { return Err(format!("{} has nothing of that kind", file.display())); }
            let v = cx.vehicle()?; let st = v.state().map_err(s)?; if check(vehicle_kind(st.class), &p) && !force { return Err("not sent; fix the errors above or pass --force".into()); }
            if st.armed { cx.confirm("The vehicle is armed. Replace its plan now?")?; } v.upload_plan(kind.into(), items, &mut bar("Upload")).map_err(s)?; out!("{} items sent.", items.len());
        }
        Cmd::Clear { kind } => { let v = cx.vehicle()?; cx.confirm("Delete it from the vehicle?")?; v.clear_plan(kind.into()).map_err(s)?; out!("Cleared."); }
        Cmd::Show { file, speed } => {
            let p = load_plan(&file)?; for (n, k) in [("Mission", PlanKind::Mission), ("Fence", PlanKind::Fence), ("Rally", PlanKind::Rally)] { let it = p.items(k); if it.is_empty() { continue; } out!("{n}"); for i in it { out!("{:>4} {:<26}{}{}", i.seq, commands::name(i.command), if commands::has_location(i.command, i.frame) && (i.x != 0 || i.y != 0) { format!("{:.7}, {:.7}  {} m", i.lat(), i.lon(), i.z) } else { String::new() }, if i.params.iter().any(|x| *x != 0.0) { format!("  {:?}", i.params) } else { String::new() }); } }
            let t = stats::mission_stats(&p.mission, p.vehicle, stats::Speeds { cruise_ms: speed, ..Default::default() }, None); out!("Distance {:.2} km, about {:.0} min at {speed} m/s{}", t.distance_m / 1000.0, (t.time_s / 60.0).ceil(), t.max_distance_from_home_m.map(|d| format!(", up to {d:.0} m from home")).unwrap_or_default()); check(p.vehicle, &p);
        }
        Cmd::Convert { from, to, kind } => { let p = load_plan(&from)?; if to.exists() { cx.confirm(&format!("{} exists. Replace it?", to.display()))?; } files::save_plan(&to, &p, kind.into()).map_err(s)?; out!("{}", to.display()); }
        Cmd::Cameras => for (n, _) in CAMERAS { out!("{n}"); },
        Cmd::Survey(a) => {
            let poly = polygon(&a.polygon)?; let q = a.camera.to_lowercase(); let (name, cam) = CAMERAS.iter().find(|c| c.0.to_lowercase().contains(&q)).ok_or(format!("no camera matches '{}'", a.camera))?;
            let home = a.home.as_ref().map(|h| { let v: Vec<f64> = h.split(',').map(|x| x.trim().parse().map_err(|_| format!("bad home '{h}'"))).collect::<Result<_, String>>()?; match v[..] { [a, b] => Ok((a, b, 0.0)), [a, b, c] => Ok((a, b, c)), _ => Err(format!("bad home '{h}'")) } }).transpose()?;
            let mut sv = Survey::from_camera(cam, if a.portrait { Orientation::Portrait } else { Orientation::Landscape }, a.altitude, a.front / 100.0, a.side / 100.0).map_err(s)?;
            sv.overshoot_m = a.overshoot; sv.crosshatch = a.crosshatch; if let Some(h) = home { sv.start = Start::Nearest(LatLon::new(h.0, h.1)); } sv.angle_deg = match a.angle { Some(x) => x, None => sv.optimal_angle(&poly).map_err(s)? };
            let g = sv.grid(&poly).map_err(s)?; let body = g.items(); let h = home.unwrap_or((poly[0].lat, poly[0].lon, 0.0)); let mut m = vec![MissionItem::global(16, 0, h.0, h.1, h.2 as f32)];
            if a.complete { m.push(MissionItem::global(22, 3, h.0, h.1, a.altitude as f32)); } m.extend(body); if a.complete { let mut r = MissionItem::global(20, 3, 0.0, 0.0, 0.0); r.frame = 3; m.push(r); } m.iter_mut().enumerate().for_each(|(i, x)| x.seq = i as u16);
            if a.out.exists() { cx.confirm(&format!("{} exists. Replace it?", a.out.display()))?; } files::save_plan(&a.out, &Plan { mission: m, ..Default::default() }, PlanKind::Mission).map_err(s)?; let t = g.stats(a.speed, 5.0);
            out!("{name}: {} lines at {:.0}°, {} photos, {:.1} cm/pixel, {:.2} ha, {:.2} km, about {:.0} min", t.lines, sv.angle_deg, t.photos, cam.gsd_cm(a.altitude), t.area_m2 / 1e4, t.distance_m / 1000.0, (t.time_s / 60.0).ceil()); if let Some(i) = t.photo_interval_s { out!("One photo every {i:.1} s at {} m/s", a.speed); }
        }
    }
    Ok(())
}
