//! The preferences dialog. The service stores every setting.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use polydrop_client::{Action, Snapshot};

use crate::window::Ui;

pub struct Preferences {
    pub dialog: adw::PreferencesDialog,
    name: adw::EntryRow,
    /// The name the service had at the last update, to tell a draft from it.
    shown_name: RefCell<String>,
    quick_share: adw::SwitchRow,
    hotspot: adw::SwitchRow,
    airdrop: adw::SwitchRow,
    folder: adw::ActionRow,
    history: adw::SwitchRow,
    /// Set while the switches follow the service and not the user.
    updating: Rc<Cell<bool>>,
}

fn group(title: &str, rows: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    for row in rows {
        group.add(*row);
    }
    group
}

impl Preferences {
    pub fn new(ui: &Rc<Ui>, state: &Snapshot) -> Self {
        let updating = Rc::new(Cell::new(false));
        let switch = |title: &str, subtitle: &str, action: fn(bool) -> Action| {
            let row = adw::SwitchRow::builder()
                .title(title)
                .subtitle(subtitle)
                .build();
            let (ui, updating) = (ui.clone(), updating.clone());
            row.connect_active_notify(move |row| {
                if !updating.get() {
                    ui.act(action(row.is_active()));
                }
            });
            row
        };
        let name = adw::EntryRow::builder()
            .title("Device name, empty for the computer’s own")
            .show_apply_button(true)
            .build();
        let this = ui.clone();
        name.connect_apply(move |row| this.act(Action::SetDeviceName(row.text().into())));

        let choose = gtk::Button::builder()
            .label("Change…")
            .valign(gtk::Align::Center)
            .build();
        let folder = adw::ActionRow::builder()
            .title("Download Folder")
            .use_markup(false)
            .activatable_widget(&choose)
            .build();
        folder.add_suffix(&choose);
        let this = ui.clone();
        choose.connect_clicked(move |_| {
            let ui = this.clone();
            glib::spawn_future_local(async move {
                let now = gio::File::for_path(ui.snapshot().download_dir);
                let dialog = gtk::FileDialog::builder()
                    .title("Download Folder")
                    .initial_folder(&now)
                    .build();
                // An error means that the user closed the dialog.
                if let Ok(folder) = dialog.select_folder_future(Some(&ui.window)).await
                    && let Some(path) = folder.path()
                {
                    ui.act(Action::SetDownloadDir(path));
                }
            });
        });

        let quick_share = switch(
            "Quick Share",
            "Exchange files with Android phones on the same Wi-Fi. For a large file, this computer may join the phone’s own Wi-Fi for a few seconds.",
            Action::SetQuickShare,
        );
        let hotspot = switch(
            "Allow Wi-Fi-only protection on hotspots",
            "If the phone offers a hotspot, allow it to use Wi-Fi protection alone. This reduces security. It does not force a hotspot or change LAN encryption.",
            Action::SetAllowUnencryptedHotspot,
        );
        let airdrop = switch("AirDrop (Experimental)", "", Action::SetAirDrop);
        let history = switch(
            "Remember Transfers",
            "Names, sizes and results of the last 100",
            Action::SetHistory,
        );
        let clear = gtk::Button::builder()
            .label("Clear")
            .valign(gtk::Align::Center)
            .css_classes(["destructive-action"])
            .build();
        let this = ui.clone();
        clear.connect_clicked(move |_| this.act(Action::ClearHistory));
        let clear_row = adw::ActionRow::builder()
            .title("Clear History")
            .activatable_widget(&clear)
            .build();
        clear_row.add_suffix(&clear);

        let page = adw::PreferencesPage::new();
        page.add(&group(
            "This Computer",
            &[name.upcast_ref(), folder.upcast_ref()],
        ));
        page.add(&group(
            "Sharing",
            &[
                quick_share.upcast_ref(),
                hotspot.upcast_ref(),
                airdrop.upcast_ref(),
            ],
        ));
        page.add(&group(
            "History",
            &[history.upcast_ref(), clear_row.upcast_ref()],
        ));
        let dialog = adw::PreferencesDialog::builder()
            .title("Preferences")
            .build();
        dialog.add(&page);

        let this = Self {
            dialog,
            name,
            shown_name: RefCell::default(),
            quick_share,
            hotspot,
            airdrop,
            folder,
            history,
            updating,
        };
        this.update(state);
        this
    }

    pub fn update(&self, state: &Snapshot) {
        self.updating.set(true);
        self.quick_share.set_active(state.quick_share_enabled);
        self.hotspot.set_active(state.allow_unencrypted_hotspot);
        self.hotspot.set_sensitive(state.quick_share_enabled);
        self.airdrop.set_active(state.airdrop_enabled);
        self.airdrop
            .set_sensitive(state.airdrop_problem.is_none() || state.airdrop_enabled);
        self.airdrop
            .set_subtitle(&state.airdrop_problem.clone().map_or_else(
                || "Exchange files with Apple devices. It makes this Mac visible to everyone nearby and may slow Wi-Fi. Galaxy phones leave their Wi-Fi meanwhile, so use Quick Share for them.".into(),
                |problem| glib::markup_escape_text(&problem).to_string(),
            ));
        self.history.set_active(state.history_enabled);
        self.folder.set_subtitle(&state.download_dir);
        if *self.shown_name.borrow() != state.device_name {
            let draft = self.name.text();
            // Writing in the entry makes the apply button appear, so keep a draft only.
            if draft.is_empty() || draft == *self.shown_name.borrow() {
                self.name.set_show_apply_button(false);
                self.name.set_text(&state.device_name);
                self.name.set_show_apply_button(true);
            }
            self.shown_name.replace(state.device_name.clone());
        }
        self.updating.set(false);
    }
}
