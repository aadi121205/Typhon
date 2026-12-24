//! Typhon ground station, GTK4.
use typhon_ui::Page;
const PAGES: &[Page] = &[typhon_page_fly::PAGES[0], typhon_page_plan::PAGES[0], typhon_page_setup::PAGES[0], typhon_page_setup::PAGES[1], typhon_page_data::PAGES[0], typhon_page_data::PAGES[1], typhon_page_data::PAGES[2]];
fn main() -> gtk4::glib::ExitCode { typhon_ui::shell::run(PAGES) }
