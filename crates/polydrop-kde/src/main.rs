//! `polydrop-kde`, the PolyDrop app for KDE Plasma. Closing it does not stop the service.

mod backend;
mod view;

use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QString, QUrl};
use cxx_qt_lib_extras::QApplication;

/// Matches the name of the launcher file, so Plasma can find the icon.
const APP_ID: &str = "io.github.v4sj4n.PolyDrop.Kde";
const MAIN: &str = "qrc:/qt/qml/io/github/v4sj4n/PolyDrop/qml/Main.qml";

fn main() {
    let mut app = QApplication::new();
    if let Some(mut app) = app.as_mut() {
        app.as_mut()
            .set_application_name(&QString::from("polydrop-kde"));
        app.as_mut()
            .set_application_display_name(&QString::from("PolyDrop"));
        app.set_application_version(&QString::from(env!("CARGO_PKG_VERSION")));
    }
    QGuiApplication::set_desktop_file_name(&QString::from(APP_ID));

    let mut engine = QQmlApplicationEngine::new();
    if let Some(mut engine) = engine.as_mut() {
        engine
            .as_mut()
            .on_object_creation_failed(|_, _| {
                eprintln!("The window cannot open. Is Kirigami installed?");
                std::process::exit(1);
            })
            .release();
        engine.load(&QUrl::from(MAIN));
    }
    if let Some(app) = app.as_mut() {
        std::process::exit(app.exec());
    }
}
