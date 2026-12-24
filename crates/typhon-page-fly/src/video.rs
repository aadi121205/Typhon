//! Live video from RTSP or RTP over UDP, beside the map or in its place, with recording.
use gst::prelude::*;
use gstreamer as gst;
use gtk::{gdk, glib};
use gtk4 as gtk;
use gtk::prelude::{BoxExt, ButtonExt, EditableExt, EntryExt, ToggleButtonExt, WidgetExt};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use typhon_ui::{ui, Ctx};

const KEY: &str = "fly.video";
/// Without a picture for this long the stream is opened again.
const SILENCE: std::time::Duration = std::time::Duration::from_secs(6);

#[derive(Debug, Clone, PartialEq)]
pub enum Source { Rtsp(String), Udp { port: u16, h265: bool } }
/// `rtsp://…`, `udp:5600`, `udp://:5600`, `udp://0.0.0.0:5600` or just a port. The codec matters for UDP only: RTSP tells.
pub fn parse(t: &str, h265: bool) -> Result<Source, String> {
    let t = t.trim(); let l = t.to_lowercase();
    if l.starts_with("rtsp://") || l.starts_with("rtsps://") || l.starts_with("rtspt://") { return if l.split_once("://").is_some_and(|x| !x.1.trim_matches('/').is_empty()) { Ok(Source::Rtsp(t.into())) } else { Err("The address has no host".into()) }; }
    let p = l.strip_prefix("udp").map(|r| r.trim_start_matches(':').trim_start_matches('/')).unwrap_or(&l); let p = p.rsplit(':').next().unwrap_or(p).trim_end_matches('/');
    match p.parse::<u16>() { Ok(port) if port > 0 => Ok(Source::Udp { port, h265 }), _ => Err("Use rtsp://camera/stream or udp:5600".into()) }
}
/// An address without the password in it.
pub fn redact(t: &str) -> String { match (t.find("://"), t.rfind('@')) { (Some(a), Some(b)) if b > a => format!("{}***{}", &t[..a + 3], &t[b..]), _ => t.into() } }

struct Playing { pipe: gst::Pipeline, tee: gst::Element, h265: Arc<std::sync::atomic::AtomicBool>, frames: Arc<AtomicU64>, _bus: gst::bus::BusWatchGuard, rec: Option<Recording> }
struct Recording { bin: gst::Bin, pad: gst::Pad, path: PathBuf }

fn make(name: &str) -> Result<gst::Element, String> { gst::ElementFactory::make(name).build().map_err(|_| format!("The GStreamer element '{name}' is missing. Install the GStreamer plugin packages (base, good, bad, libav, gtk4).")) }
fn link(e: &[&gst::Element]) -> Result<(), String> { gst::Element::link_many(e.iter().copied()).map_err(|e| e.to_string()) }

/// Source to tee. Depayloader and parser follow from the codec, which RTSP announces only once connected.
fn chain(pipe: &gst::Pipeline, h265: bool, tee: &gst::Element) -> Result<gst::Element, String> {
    let (d, p) = if h265 { ("rtph265depay", "h265parse") } else { ("rtph264depay", "h264parse") }; let (d, p) = (make(d)?, make(p)?); p.set_property("config-interval", -1i32);
    pipe.add_many([&d, &p]).map_err(|e| e.to_string())?; link(&[&d, &p, tee])?; for e in [&p, &d] { e.sync_state_with_parent().map_err(|e| e.to_string())?; } Ok(d)
}

impl Playing {
    /// Runs on the main thread because the sink belongs to it; nothing here waits.
    fn start(s: &Source, latency: u32, message: impl Fn(Result<(), String>) + 'static) -> Result<(Self, gdk::Paintable), String> {
        let pipe = gst::Pipeline::new(); let tee = make("tee")?; tee.set_property("allow-not-linked", true); let q = make("queue")?; let dec = make("decodebin3")?; let conv = make("videoconvert")?; let sink = make("gtk4paintablesink")?;
        // Late pictures are worthless: keep only the newest.
        sink.set_property("sync", false); pipe.add_many([&tee, &q, &dec, &conv, &sink]).map_err(|e| e.to_string())?; link(&[&tee, &q, &dec])?; link(&[&conv, &sink])?;
        let c = conv.downgrade(); dec.connect_pad_added(move |_, p| if let Some(s) = c.upgrade().and_then(|c| c.static_pad("sink")) { if !s.is_linked() && p.name().starts_with("video") { let _ = p.link(&s); } });
        let frames = Arc::new(AtomicU64::new(0)); let f = frames.clone(); if let Some(p) = conv.static_pad("src") { p.add_probe(gst::PadProbeType::BUFFER, move |_, _| { f.fetch_add(1, Relaxed); gst::PadProbeReturn::Ok }); }
        let is265 = Arc::new(std::sync::atomic::AtomicBool::new(false));
        match s {
            Source::Udp { port, h265 } => {
                is265.store(*h265, Relaxed); let src = make("udpsrc")?; src.set_property("port", *port as i32); src.set_property("caps", gst::Caps::builder("application/x-rtp").field("media", "video").field("clock-rate", 90000i32).field("encoding-name", if *h265 { "H265" } else { "H264" }).build());
                let jb = make("rtpjitterbuffer")?; jb.set_property("latency", latency); pipe.add_many([&src, &jb]).map_err(|e| e.to_string())?; let d = chain(&pipe, *h265, &tee)?; link(&[&src, &jb, &d])?;
            }
            Source::Rtsp(u) => {
                let src = make("rtspsrc")?; src.set_property("location", u); src.set_property("latency", latency); src.set_property_from_str("protocols", "tcp+udp-mcast+udp"); pipe.add(&src).map_err(|e| e.to_string())?; let (p, t, k) = (pipe.downgrade(), tee.downgrade(), is265.clone());
                src.connect_pad_added(move |src, pad| {
                    let (Some(pipe), Some(tee)) = (p.upgrade(), t.upgrade()) else { return }; let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None)); let Some(st) = caps.structure(0) else { return };
                    // Cameras often send sound as well; it is left alone.
                    if st.get::<&str>("media") != Ok("video") || tee.static_pad("sink").is_none_or(|s| s.is_linked()) { return; } let h265 = match st.get::<&str>("encoding-name") { Ok("H264") => false, Ok("H265") => true, o => { gst::element_error!(src, gst::StreamError::CodecNotFound, ("The camera sends {}, which is not H.264 or H.265", o.unwrap_or("an unknown format"))); return } }; k.store(h265, Relaxed);
                    if let Some(s) = chain(&pipe, h265, &tee).ok().and_then(|d| d.static_pad("sink")) { let _ = pad.link(&s); }
                });
            }
        }
        let bus = pipe.bus().ok_or("no bus")?; let guard = bus.add_watch_local(move |_, m| { match m.view() { gst::MessageView::Error(e) => message(Err(e.error().to_string())), gst::MessageView::Eos(_) => message(Err("The stream ended".into())), _ => {} } glib::ControlFlow::Continue }).map_err(|e| e.to_string())?;
        let paint = sink.property::<gdk::Paintable>("paintable"); let me = Self { pipe, tee, h265: is265, frames, _bus: guard, rec: None };
        if me.pipe.set_state(gst::State::Playing).is_err() { me.stop(); return Err("The stream could not be opened".into()); } Ok((me, paint))
    }
    fn record(&mut self, path: PathBuf) -> Result<(), String> {
        // Its own parser: the muxer wants another stream format than the decoder.
        let bin = gst::Bin::new(); let (q, p, m, f) = (make("queue")?, make(if self.h265.load(Relaxed) { "h265parse" } else { "h264parse" })?, make("matroskamux")?, make("filesink")?);
        m.set_property("offset-to-zero", true); f.set_property("location", path.to_string_lossy().as_ref()); f.set_property("async", false); f.set_property("sync", false); bin.add_many([&q, &p, &m, &f]).map_err(|e| e.to_string())?; link(&[&q, &p, &m, &f])?;
        // Start at a key frame; anything before it cannot be decoded.
        let sink = q.static_pad("sink").ok_or("no pad")?; sink.add_probe(gst::PadProbeType::BUFFER, |_, i| match &i.data { Some(gst::PadProbeData::Buffer(b)) if b.flags().contains(gst::BufferFlags::DELTA_UNIT) => gst::PadProbeReturn::Drop, _ => gst::PadProbeReturn::Remove });
        let ghost = gst::GhostPad::with_target(&sink).map_err(|e| e.to_string())?; bin.add_pad(&ghost).map_err(|e| e.to_string())?; self.pipe.add(&bin).map_err(|e| e.to_string())?; bin.sync_state_with_parent().map_err(|_| format!("Cannot write {}", path.display()))?;
        let pad = self.tee.request_pad_simple("src_%u").ok_or("no pad")?; if pad.link(&ghost).is_err() { let _ = bin.set_state(gst::State::Null); let _ = self.pipe.remove(&bin); return Err("The recording could not be started".into()); } self.rec = Some(Recording { bin, pad, path }); Ok(())
    }
    /// Closes the file properly while the picture goes on. `done` runs on a GStreamer thread.
    fn stop_recording(&mut self, done: impl FnOnce(PathBuf) + Send + 'static) {
        let Some(Recording { bin, pad, path }) = self.rec.take() else { return }; let (tee, pipe) = (self.tee.clone(), self.pipe.clone()); let done = std::sync::Mutex::new(Some(done)); let bin2 = bin.clone(); let path2 = path.clone();
        let out = bin.children().into_iter().find(|e| e.factory().is_some_and(|f| f.name() == "filesink")).and_then(|f| f.static_pad("sink"));
        if let Some(p) = out { p.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, i| {
            if !matches!(&i.data, Some(gst::PadProbeData::Event(e)) if e.type_() == gst::EventType::Eos) { return gst::PadProbeReturn::Ok; }
            // An element cannot stop itself from its own thread.
            let (b, p, f, d) = (bin2.clone(), pipe.clone(), path2.clone(), done.lock().ok().and_then(|mut d| d.take())); std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(50)); let _ = b.set_state(gst::State::Null); let _ = p.remove(&b); if let Some(d) = d { d(f); } }); gst::PadProbeReturn::Drop
        }); }
        pad.add_probe(gst::PadProbeType::IDLE, move |p, _| { if let Some(s) = p.peer() { let _ = p.unlink(&s); let _ = s.send_event(gst::event::Eos::new()); } tee.release_request_pad(p); gst::PadProbeReturn::Remove });
    }
    /// Leaves the main thread, because closing an RTSP session waits for the camera.
    fn stop(mut self) {
        let recording = self.rec.is_some(); let (tx, rx) = std::sync::mpsc::channel(); if recording { self.stop_recording(move |_| { let _ = tx.send(()); }); }
        let p = self.pipe.clone(); std::thread::spawn(move || { if recording { let _ = rx.recv_timeout(std::time::Duration::from_secs(3)); } let _ = p.set_state(gst::State::Null); });
    }
}

pub struct Video { pub view: gtk::Overlay, pub panel: gtk::Box, ctx: Rc<Ctx>, picture: gtk::Picture, status: gtk::Label, play: RefCell<Option<Playing>>, wanted: Cell<bool>, entry: gtk::Entry, codec: gtk::DropDown, start: gtk::Button, rec: gtk::ToggleButton, seen: Cell<(u64, Option<std::time::Instant>)>, retry: Cell<bool>, visible: Box<dyn Fn(bool)>, ready: Cell<bool>, epoch: Cell<u32> }
impl Video {
    /// `visible` is told when the picture should appear or go.
    pub fn new(ctx: &Rc<Ctx>, visible: impl Fn(bool) + 'static) -> Rc<Self> {
        let picture = gtk::Picture::builder().content_fit(gtk::ContentFit::Contain).css_classes(["fly-video"]).build(); picture.set_size_request(80, 60); let view = gtk::Overlay::builder().child(&picture).build(); let status = ui::wrapped("", &["map-overlay"]); status.set_halign(gtk::Align::Center); status.set_valign(gtk::Align::Center); status.set_visible(false); view.add_overlay(&status);
        let panel = ui::vbox(8); let (addr, h265) = ctx.config.borrow().extra.get(KEY).and_then(|s| s.split_once(' ').map(|(c, a)| (a.to_string(), c == "h265"))).unwrap_or(("udp:5600".into(), false));
        let entry = gtk::Entry::builder().text(&addr).placeholder_text("rtsp://192.168.1.10:8554/main or udp:5600").build(); entry.set_widget_name("fly-video-address"); let codec = gtk::DropDown::from_strings(&["H.264", "H.265"]); codec.set_selected(h265 as u32); codec.set_widget_name("fly-video-codec");
        let start = gtk::Button::builder().label("Show video").css_classes(["suggested-action"]).build(); start.set_widget_name("fly-video-start"); let rec = gtk::ToggleButton::builder().label("Record").sensitive(false).build(); rec.set_widget_name("fly-video-record");
        panel.append(&ui::label("Address", &["dim", "caption"])); panel.append(&entry); let r = ui::hbox(6); let l = ui::label("Codec, for UDP", &["dim"]); l.set_hexpand(true); r.append(&l); r.append(&codec); panel.append(&r); let r = ui::hbox(6); r.set_homogeneous(true); r.append(&start); r.append(&rec); panel.append(&r);
        panel.append(&ui::wrapped("Recordings go to the Typhon folder in your videos. Click the small picture to swap video and map.", &["dim", "caption"]));
        let me = Rc::new(Self { view, panel, ctx: ctx.clone(), picture, status, play: Default::default(), wanted: Cell::new(false), entry, codec, start, rec, seen: Cell::new((0, None)), retry: Cell::new(false), visible: Box::new(visible), ready: Cell::new(false), epoch: Cell::new(0) });
        let w = Rc::downgrade(&me); me.start.connect_clicked(move |_| if let Some(m) = w.upgrade() { if m.wanted.get() { m.close(); } else { m.open(); } }); let w = Rc::downgrade(&me); me.entry.connect_activate(move |_| if let Some(m) = w.upgrade() { m.close(); m.open(); });
        let w = Rc::downgrade(&me); me.rec.connect_toggled(move |b| if let Some(m) = w.upgrade() { m.record(b.is_active()); });
        let w = Rc::downgrade(&me); glib::timeout_add_local(std::time::Duration::from_millis(500), move || { let Some(m) = w.upgrade() else { return glib::ControlFlow::Break }; m.watch(); glib::ControlFlow::Continue });
        let w = Rc::downgrade(&me); ctx.window.connect_destroy(move |_| if let Some(m) = w.upgrade() { m.close(); }); me
    }
    pub fn frames(&self) -> u64 { self.play.borrow().as_ref().map_or(0, |p| p.frames.load(Relaxed)) }
    pub fn open(self: &Rc<Self>) {
        let s = match parse(&self.entry.text(), self.codec.selected() == 1) { Ok(s) => s, Err(e) => return self.ctx.error(&e) }; let v = format!("{} {}", if self.codec.selected() == 1 { "h265" } else { "h264" }, self.entry.text().trim()); if self.ctx.config.borrow().extra.get(KEY) != Some(&v) { self.ctx.save_config(|c| { c.extra.insert(KEY.into(), v); }); }
        self.wanted.set(true); self.start.set_label("Hide video"); (self.visible)(true); self.say(Some(&match &s { Source::Rtsp(u) => format!("Connecting to {}…", redact(u)), Source::Udp { port, .. } => format!("Waiting for video on port {port}…") }));
        if self.ready.get() { return self.begin(&s); }
        // The first start looks through all plugins, which can take seconds.
        let w = Rc::downgrade(self); self.ctx.run(|| gst::init().map_err(|e| e.to_string()), move |c, r| if let Some(m) = w.upgrade() { match r { Ok(()) => { m.ready.set(true); if m.wanted.get() && m.play.borrow().is_none() { m.begin(&s); } } Err(e) => { m.close(); c.error(&e); } } });
    }
    fn begin(self: &Rc<Self>, s: &Source) {
        self.drop_stream(); let n = self.epoch.get() + 1; self.epoch.set(n); let w = Rc::downgrade(self); let r = Playing::start(s, 100, move |m| if let (Some(v), Err(e)) = (w.upgrade(), m) { if v.epoch.get() == n { v.again(&e); } });
        match r { Ok((p, paint)) => { self.picture.set_paintable(Some(&paint)); *self.play.borrow_mut() = Some(p); self.seen.set((0, Some(std::time::Instant::now()))); } Err(e) => { self.close(); self.ctx.error(&e); } }
    }
    fn drop_stream(&self) { if let Some(p) = self.play.take() { p.stop(); } self.rec.set_sensitive(false); if self.rec.is_active() { self.rec.set_active(false); } }
    fn say(&self, t: Option<&str>) { self.status.set_visible(t.is_some()); if let Some(t) = t { ui::set_text(&self.status, t); } }
    fn again(self: &Rc<Self>, why: &str) {
        if !self.wanted.get() || self.retry.replace(true) { return; } self.say(Some(&format!("{}. Trying again…", redact(why).trim_end_matches('.')))); let w = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(2, move || if let Some(m) = w.upgrade() { m.retry.set(false); if m.wanted.get() { if let Ok(s) = parse(&m.entry.text(), m.codec.selected() == 1) { m.begin(&s); } } });
    }
    fn watch(self: &Rc<Self>) {
        let n = self.frames(); let (old, t) = self.seen.get(); if self.play.borrow().is_none() { return; }
        if n != old { self.seen.set((n, Some(std::time::Instant::now()))); if !self.retry.get() { self.say(None); }
        if !self.rec.is_sensitive() { self.rec.set_sensitive(true); } } else if t.is_some_and(|t| t.elapsed() > SILENCE) { let udp = matches!(parse(&self.entry.text(), false), Ok(Source::Udp { .. })); if udp { if old > 0 { self.say(Some("The video has stopped. Waiting for it to come back…")); } } else { self.again("No picture from the camera"); } }
    }
    pub fn close(&self) { self.wanted.set(false); self.epoch.set(self.epoch.get() + 1); self.drop_stream(); self.picture.set_paintable(gdk::Paintable::NONE); self.start.set_label("Show video"); self.say(None); (self.visible)(false); }
    fn record(self: &Rc<Self>, on: bool) {
        if on {
            let dir = glib::user_special_dir(glib::UserDirectory::Videos).unwrap_or_else(glib::home_dir).join("Typhon"); let f = dir.join(format!("{}.mkv", typhon_core::hub::stamp(typhon_core::now_us() / 1_000_000)));
            let r = std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display())).and_then(|_| self.play.borrow_mut().as_mut().ok_or("No video".to_string()).and_then(|p| p.record(f)));
            match r { Ok(()) => { self.rec.set_label("Stop recording"); self.rec.add_css_class("fly-recording"); } Err(e) => { self.rec.set_active(false); self.ctx.error(&e); } }
        } else {
            self.rec.set_label("Record"); self.rec.remove_css_class("fly-recording"); let (tx, rx) = std::sync::mpsc::channel(); let mut g = self.play.borrow_mut(); let Some(p) = g.as_mut().filter(|p| p.rec.is_some()) else { return }; p.stop_recording(move |f| { let _ = tx.send(f); }); drop(g);
            self.ctx.run(move || rx.recv_timeout(std::time::Duration::from_secs(5)).ok(), |c, f| match f { Some(f) => c.toast(&format!("Saved {}", f.display())), None => c.error("The recording may be incomplete") });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses() {
        assert_eq!(parse("rtsp://cam/main", false), Ok(Source::Rtsp("rtsp://cam/main".into())));
        for s in ["udp:5600", "udp://:5600", "udp://0.0.0.0:5600", "5600", " UDP:5600/"] { assert_eq!(parse(s, true), Ok(Source::Udp { port: 5600, h265: true }), "{s}"); }
        for s in ["", "rtsp://", "http://x", "udp:0", "udp:99999", "udp"] { assert!(parse(s, false).is_err(), "{s}"); }
    }
    #[test]
    fn passwords_are_not_shown() { assert_eq!(redact("rtsp://me:se@cret@cam/1"), "rtsp://***@cam/1"); assert_eq!(redact("rtsp://cam/1"), "rtsp://cam/1"); }
}
