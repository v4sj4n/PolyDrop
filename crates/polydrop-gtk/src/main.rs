//! `polydrop-gtk`, the PolyDrop app for GNOME. Closing it does not stop the service.

mod list;
mod preferences;
mod rows;
mod window;

use adw::prelude::*;

/// Matches the name of the launcher file. The service owns the name without `.Gtk`.
const APP_ID: &str = "io.github.v4sj4n.PolyDrop.Gtk";
const ICON: &str = "PolyDrop";

fn main() -> gtk::glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        gtk::Window::set_default_icon_name(ICON);
        let css = gtk::CssProvider::new();
        css.load_from_string(
            ".polydrop-code { font-size: 1.6em; font-weight: 700; letter-spacing: 0.12em; }
             .polydrop-brand label { padding: 0; }",
        );
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
    app.connect_activate(|app| match app.active_window() {
        Some(window) => window.present(),
        None => window::open(app),
    });
    app.run()
}
