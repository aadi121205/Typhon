//! Application window: navigation, top bar, command line options and screenshots.
use crate::{topbar, ui};
use adw::prelude::*;
use crate::ctx::Ctx;
use gtk4 as gtk;
use gtk::{gio, glib};
use libadwaita as adw;
use std::rc::Rc;

/// One entry in the navigation rail. `build` runs once, at startup.
#[derive(Clone, Copy)]
pub struct Page { pub id: &'static str, pub name: &'static str, pub icon: &'static str, pub build: fn(&Rc<Ctx>) -> gtk::Widget }

#[derive(Default, Clone)]
struct Args { connect: Vec<String>, page: Option<String>, screenshot: Option<String>, after: f64, size: Option<(i32, i32)>, theme: Option<String> }
fn args() -> Result<Args, String> {
    let mut a = Args { after: 8.0, ..Default::default() }; let mut i = std::env::args().skip(1);
    while let Some(k) = i.next() {
        let mut v = || i.next().ok_or(format!("{k} needs a value"));
        match k.as_str() { "-c" | "--connect" => a.connect.push(v()?), "--page" => a.page = Some(v()?), "--screenshot" => a.screenshot = Some(v()?), "--after" => a.after = v()?.parse().map_err(|_| "bad --after")?, "--size" => { let s = v()?; let (w, h) = s.split_once('x').ok_or("use --size WxH")?; a.size = Some((w.parse().map_err(|_| "bad size")?, h.parse().map_err(|_| "bad size")?)); } "--theme" => a.theme = Some(v()?),
            "-h" | "--help" => { println!("typhon-gui [-c CONNECTION]... [--page fly|plan|setup|tune|params|logs|inspect] [--theme dark|light|system] [--size WxH]\n           [--screenshot FILE.png --after SECONDS]"); std::process::exit(0) } _ => return Err(format!("unknown option {k}")) }
    }
    Ok(a)
}
/// Run the application with these pages; the first one is shown at startup.
pub fn run(pages: &'static [Page]) -> glib::ExitCode {
    let a = match args() { Ok(a) => a, Err(e) => { eprintln!("typhon-gui: {e}"); return glib::ExitCode::from(2) } };
    let app = adw::Application::builder().application_id("io.github.typhon.Gcs").flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_activate(move |app| build(app, &a, pages)); app.run_with_args::<&str>(&[])
}
fn build(app: &adw::Application, a: &Args, pages: &'static [Page]) {
    typhon_widgets::style::install(); app_css(); let (w, h) = a.size.unwrap_or((1280, 720));
    let win = adw::ApplicationWindow::builder().application(app).title("Typhon").default_width(w).default_height(h).build(); win.set_size_request(900, 560);
    let stack = gtk::Stack::builder().hexpand(true).vexpand(true).transition_type(gtk::StackTransitionType::None).build(); let toasts = adw::ToastOverlay::new(); let ctx = Ctx::new(win.clone(), toasts.clone(), stack.clone());
    let theme = a.theme.clone().unwrap_or_else(|| ctx.config.borrow().theme.clone()); set_theme(&theme);
    let rail = ui::vbox(2); rail.add_css_class("nav-rail"); let mut first: Option<gtk::ToggleButton> = None; let mut tabs = vec![];
    for (i, Page { id, name, icon, build }) in pages.iter().enumerate() {
        stack.add_named(&build(&ctx), Some(id)); let c = ui::vbox(2); c.append(&gtk::Image::from_icon_name(icon)); let l = ui::label(name, &["caption"]); l.set_xalign(0.5); c.append(&l);
        let b = gtk::ToggleButton::builder().child(&c).css_classes(["flat"]).tooltip_text(format!("{name} (Alt+{})", i + 1)).build(); if let Some(f) = &first { b.set_group(Some(f)); } else { first = Some(b.clone()); }
        let s = stack.clone(); b.connect_toggled(move |b| if b.is_active() { s.set_visible_child_name(id) }); rail.append(&b); tabs.push((*id, b));
        let act = gio::SimpleAction::new(&format!("page-{id}"), None); let s = stack.clone(); act.connect_activate(move |_, _| s.set_visible_child_name(id)); win.add_action(&act); app.set_accels_for_action(&format!("win.page-{id}"), &[&format!("<Alt>{}", i + 1)]);
    }
    let t2 = tabs.clone(); stack.connect_visible_child_name_notify(move |s| if let Some(n) = s.visible_child_name() { if let Some((_, b)) = t2.iter().find(|x| x.0 == n) { b.set_active(true) } }); tabs[0].1.set_active(true);
    let sp = gtk::Box::builder().vexpand(true).build(); rail.append(&sp); { let c = ctx.clone(); rail.append(&ui::icon_button("weather-clear-night-symbolic", "Switch between dark and light (Ctrl+Shift+T)", move |_| toggle_theme(&c))); }
    let act = gio::SimpleAction::new("theme", None); { let c = ctx.clone(); act.connect_activate(move |_, _| toggle_theme(&c)); } win.add_action(&act); app.set_accels_for_action("win.theme", &["<Ctrl><Shift>t"]);
    let body = ui::hbox(0); body.append(&rail); body.append(&stack); toasts.set_child(Some(&body)); let tv = adw::ToolbarView::new(); tv.add_top_bar(&topbar::build(&ctx)); tv.set_content(Some(&toasts)); win.set_content(Some(&tv));
    if let Some(p) = &a.page { ctx.show_page(p); }
    for c in &a.connect { match c.parse() { Ok(l) => { ctx.hub.connect(l); } Err(e) => ctx.error(&e) } }
    if a.connect.is_empty() && ctx.config.borrow().auto_connect { let c = ctx.config.borrow().connections.first().cloned(); if let Some(c) = c { ctx.connect(&c); } }
    let c = ctx.clone(); win.connect_close_request(move |w| {
        // Closing the station must not be an accident while something is flying.
        if c.hub.vehicle_ids().into_iter().filter_map(|i| c.hub.snapshot(i)).any(|s| s.armed && !s.link_lost()) { let w = w.clone(); c.confirm("A vehicle is armed", "Closing Typhon ends its link to the vehicle.", "Close anyway", true, move |_| w.destroy()); glib::Propagation::Stop } else { glib::Propagation::Proceed }
    });
    win.present();
    if let Some(p) = a.screenshot.clone() { let w = win.clone(); glib::timeout_add_local_once(std::time::Duration::from_secs_f64(a.after), move || { let ok = shot(&w, &p); if !ok { eprintln!("typhon-gui: screenshot failed"); } w.destroy(); }); }
    // The context lives as long as the window.
    let keep: Rc<Ctx> = ctx; win.connect_destroy(move |_| { let _ = &keep; });
}
/// Rules that belong to this application's layout rather than to the shared widget stylesheet.
fn app_css() {
    let p = gtk::CssProvider::new(); p.connect_parsing_error(|_, s, e| eprintln!("typhon-gui: css {s:?}: {e}")); p.load_from_string(include_str!("app.css"));
    if let Some(d) = gtk::gdk::Display::default() { gtk::style_context_add_provider_for_display(&d, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10); }
}
fn set_theme(t: &str) { typhon_widgets::style::set_theme(match t { "dark" => typhon_widgets::style::Theme::Dark, "light" => typhon_widgets::style::Theme::Light, _ => typhon_widgets::style::Theme::System }); }
fn toggle_theme(c: &Rc<Ctx>) { let t = if adw::StyleManager::default().is_dark() { "light" } else { "dark" }; set_theme(t); c.save_config(|x| x.theme = t.into()); }
fn shot(w: &adw::ApplicationWindow, p: &str) -> bool {
    let pa = gtk::WidgetPaintable::new(Some(w)); let (x, y) = (w.width() as f64, w.height() as f64); let s = gtk::Snapshot::new(); pa.snapshot(&s, x, y);
    match (s.to_node(), w.renderer()) { (Some(n), Some(r)) => r.render_texture(n, None).save_to_png(p).is_ok(), _ => false }
}
