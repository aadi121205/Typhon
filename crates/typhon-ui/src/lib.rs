//! What every page of the GUI shares: the application context, small helpers, the top bar and the window.
pub mod ctx;
pub mod shell;
mod topbar;
pub mod ui;
pub use ctx::Ctx;
pub use shell::Page;
