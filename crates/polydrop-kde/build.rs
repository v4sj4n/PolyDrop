use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    println!("cargo::rerun-if-changed=../polydrop-client/assets");
    CxxQtBuilder::new_qml_module(QmlModule::new("io.github.v4sj4n.PolyDrop").qml_files([
        "qml/Main.qml",
        "qml/MainPage.qml",
        "qml/SettingsPage.qml",
        "qml/Section.qml",
        "qml/SwitchRow.qml",
        "qml/DeviceRow.qml",
        "qml/TransferRow.qml",
    ]))
    .file("src/backend.rs")
    .qrc("devices.qrc")
    .build();
}
