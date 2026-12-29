//! The object that the QML pages talk to.

use std::path::PathBuf;
use std::pin::Pin;

use async_channel::Sender;
use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::{QString, QUrl};
use polydrop_client::{Action, SHOW_SECONDS, Update};

use crate::view::Model;

#[cxx_qt::bridge]
mod ffi {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(QString, view)]
        type Backend = super::BackendRust;

        /// Something the user asked for did not work.
        #[qsignal]
        fn refused(self: Pin<&mut Backend>, reason: QString);

        #[qinvokable]
        fn start(self: Pin<&mut Backend>);

        /// Shows the remaining time again, which changes without any update.
        #[qinvokable]
        fn refresh(self: Pin<&mut Backend>);

        /// One of the actions without files.
        #[qinvokable]
        fn act(self: Pin<&mut Backend>, name: &QString, value: &QString);

        #[qinvokable]
        #[cxx_name = "setSwitch"]
        fn set_switch(self: Pin<&mut Backend>, name: &QString, on: bool);

        /// `urls` is a JSON list.
        #[qinvokable]
        fn send(self: Pin<&mut Backend>, device: &QString, urls: &QString);

        #[qinvokable]
        #[cxx_name = "chooseProtocol"]
        fn choose_protocol(self: Pin<&mut Backend>, id: &QString, at: i32);
    }

    impl cxx_qt::Threading for Backend {}
}

pub struct BackendRust {
    /// What the pages show, as JSON.
    view: QString,
    model: Model,
    actions: Option<Sender<Action>>,
}

impl Default for BackendRust {
    fn default() -> Self {
        let model = Model {
            offline: Some("Connecting to the PolyDrop service.".into()),
            ..Model::default()
        };
        Self {
            view: QString::from(&model.view().to_string()),
            model,
            actions: None,
        }
    }
}

/// The path of a file on this computer.
fn local(url: &str) -> Option<PathBuf> {
    let path = QUrl::from(url).to_local_file()?.to_string();
    (!path.is_empty()).then(|| path.into())
}

impl ffi::Backend {
    fn start(mut self: Pin<&mut Self>) {
        let (actions, updates) = polydrop_client::start();
        self.as_mut().rust_mut().actions = Some(actions);
        let window = self.qt_thread();
        std::thread::spawn(move || {
            while let Ok(update) = updates.recv_blocking() {
                // An error means that the window has closed.
                if window.queue(|backend| backend.apply(update)).is_err() {
                    return;
                }
            }
        });
    }

    fn apply(mut self: Pin<&mut Self>, update: Update) {
        let mut refused = None;
        {
            let mut this = self.as_mut().rust_mut();
            let model = &mut this.model;
            match update {
                Update::State(state) => {
                    model
                        .speeds
                        .retain(|id, _| state.transfers.iter().any(|t| t.id == *id));
                    model.state = state;
                    model.offline = None;
                }
                Update::Progress { id, done, speed } => {
                    if let Some(t) = model.state.transfers.iter_mut().find(|t| t.id == id) {
                        t.done = done;
                    }
                    model.speeds.insert(id, speed);
                }
                Update::Offline(reason) => model.offline = Some(reason),
                Update::Refused(reason) => refused = Some(reason),
            }
        }
        self.as_mut().refresh();
        if let Some(reason) = refused {
            self.refused(QString::from(&reason));
        }
    }

    fn refresh(self: Pin<&mut Self>) {
        let view = self.rust().model.view().to_string();
        self.set_view(QString::from(&view));
    }

    fn pass_on(self: Pin<&mut Self>, action: Action) {
        // The channel has no limit, so this only fails when the client is gone.
        let sent = match &self.rust().actions {
            Some(actions) => actions.try_send(action).is_ok(),
            None => false,
        };
        if !sent {
            self.refused(QString::from("PolyDrop has a problem. Restart it."));
        }
    }

    fn act(self: Pin<&mut Self>, name: &QString, value: &QString) {
        let value = value.to_string();
        let action = match name.to_string().as_str() {
            "accept" => Action::Accept(value),
            "reject" => Action::Reject(value),
            "cancel" => Action::Cancel(value),
            "name" => Action::SetDeviceName(value),
            "clearHistory" => Action::ClearHistory,
            "folder" => match local(&value) {
                Some(path) => Action::SetDownloadDir(path),
                None => return,
            },
            other => unreachable!("no action {other}"),
        };
        self.pass_on(action);
    }

    fn set_switch(self: Pin<&mut Self>, name: &QString, on: bool) {
        let seconds = if on { SHOW_SECONDS } else { 0 };
        let action = match name.to_string().as_str() {
            "visible" => Action::ShowFor(seconds),
            "airdropVisible" => Action::ShowAirDrop(seconds),
            "quickShare" => Action::SetQuickShare(on),
            "hotspot" => Action::SetAllowUnencryptedHotspot(on),
            "airdrop" => Action::SetAirDrop(on),
            "history" => Action::SetHistory(on),
            other => unreachable!("no switch {other}"),
        };
        self.pass_on(action);
    }

    fn send(self: Pin<&mut Self>, device: &QString, urls: &QString) {
        let urls: Vec<String> = serde_json::from_str(&urls.to_string()).unwrap_or_default();
        let paths: Vec<_> = urls.iter().filter_map(|url| local(url)).collect();
        if paths.is_empty() {
            self.refused(QString::from("Only files on this computer can be sent."));
        } else {
            self.pass_on(Action::Send(device.to_string(), paths));
        }
    }

    fn choose_protocol(mut self: Pin<&mut Self>, id: &QString, at: i32) {
        self.as_mut()
            .rust_mut()
            .model
            .choose_protocol(&id.to_string(), at.max(0) as usize);
        self.refresh();
    }
}
