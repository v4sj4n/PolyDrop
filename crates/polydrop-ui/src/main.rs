//! `polydrop-ui`, the PolyDrop desktop app. Closing it does not stop the service.

mod browser;
mod client;
mod devices;
mod settings;
mod transfers;
mod window;

use gpui::{
    App, AppContext, Bounds, TaskExt, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use gpui_component::{Root, Theme, TitleBar};

/// Matches the name of the launcher file, so desktops can find the icon.
const APP_ID: &str = "io.github.v4sj4n.PolyDrop";

fn main() {
    let app = gpui_platform::application().with_assets(gpui_kit_assets::Assets);
    app.run(|cx: &mut App| {
        gpui_component::init(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(460.), px(640.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(320.), px(360.))),
            // A request only. A desktop that draws title bars itself says so, and then
            // the window leaves its own out.
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some(APP_ID.into()),
            ..TitleBar::window_options()
        };
        cx.open_window(options, |window, cx| {
            window.set_window_title("PolyDrop");
            Theme::sync_system_appearance(Some(window), cx);
            window
                .observe_window_appearance(|window, cx| {
                    Theme::sync_system_appearance(Some(window), cx);
                })
                .detach();
            let (actions, updates) = client::start();
            let view = cx.new(|cx| window::Window::new(actions, updates, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
