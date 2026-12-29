//! The main window. It shows the service's state and passes the user's actions on.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use async_channel::Sender;
use gtk::{gio, glib};
use polydrop_client::{
    Action, LOGO, SHOW_SECONDS, Snapshot, Update, Visibility, by_device, empty_hint, selected,
};
use polydrop_dbus::{Device, Transfer};

use crate::list::List;
use crate::preferences::Preferences;
use crate::rows::{DeviceRow, TransferRow, on_drop, set_drawing};

pub struct Ui {
    pub window: adw::ApplicationWindow,
    actions: Sender<Action>,
    data: RefCell<Data>,
    preferences: RefCell<Option<Preferences>>,
    /// Set while the widgets follow the service and not the user.
    updating: Cell<bool>,

    logo: gtk::Image,
    /// The name that other devices see.
    computer: gtk::Label,
    problem: adw::Banner,
    pages: gtk::Stack,
    offline: adw::StatusPage,
    visibility: adw::PreferencesGroup,
    quick_share: adw::SwitchRow,
    airdrop: adw::SwitchRow,
    active: adw::PreferencesGroup,
    active_rows: List<TransferRow>,
    dropped: adw::ActionRow,
    dropped_list: gtk::ListBox,
    devices: adw::PreferencesGroup,
    device_rows: List<DeviceRow>,
    no_devices: adw::StatusPage,
    recent: adw::PreferencesGroup,
    recent_rows: List<TransferRow>,
}

#[derive(Default)]
struct Data {
    state: Snapshot,
    /// Bytes per second of the running transfers, by transfer ID.
    speeds: HashMap<String, u64>,
    /// Files dropped beside the devices, waiting for one to be chosen.
    dropped: Vec<PathBuf>,
    /// How to send to a device that is listed for both protocols, by its name.
    protocols: HashMap<String, String>,
}

impl Data {
    /// The ways to reach the device whose first entry is `id`, and the one to use.
    fn device(&self, id: &str) -> Option<(Vec<&Device>, &Device)> {
        let entries = by_device(&self.state.devices)
            .into_iter()
            .find(|entries| entries[0].id == id)?;
        let device = selected(&entries, self.protocols.get(&entries[0].name));
        Some((entries, device))
    }
}

pub fn open(app: &adw::Application) {
    let (actions, updates) = polydrop_client::start();
    let ui = Ui::new(app, actions);
    let this = ui.clone();
    glib::spawn_future_local(async move {
        while let Ok(update) = updates.recv().await {
            this.apply(update);
        }
    });
    // The remaining time of visibility changes without any update.
    let this = Rc::downgrade(&ui);
    glib::timeout_add_local(Duration::from_secs(5), move || match this.upgrade() {
        Some(ui) => {
            ui.refresh_visibility();
            glib::ControlFlow::Continue
        }
        None => glib::ControlFlow::Break,
    });
    // The drawings of the devices have the color of the text.
    let this = Rc::downgrade(&ui);
    adw::StyleManager::default().connect_dark_notify(move |_| {
        if let Some(ui) = this.upgrade() {
            set_drawing(&ui.logo, LOGO);
            ui.refresh();
        }
    });
    ui.window.present();
}

impl Ui {
    fn new(app: &adw::Application, actions: Sender<Action>) -> Rc<Self> {
        let computer = gtk::Label::builder()
            .xalign(0.)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["subtitle"])
            .visible(false)
            .build();
        let name = gtk::Label::builder()
            .label("PolyDrop")
            .xalign(0.)
            .css_classes(["title"])
            .build();
        let titles = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .build();
        titles.append(&name);
        titles.append(&computer);
        let menu = gio::Menu::new();
        menu.append(Some("_Preferences"), Some("win.preferences"));
        menu.append(Some("_About PolyDrop"), Some("win.about"));
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main Menu")
            .menu_model(&menu)
            .primary(true)
            .build();
        let logo = gtk::Image::builder()
            .pixel_size(28)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let brand = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        brand.add_css_class("polydrop-brand");
        brand.append(&logo);
        brand.append(&titles);
        let header = adw::HeaderBar::builder().title_widget(&brand).build();
        header.pack_end(&menu_button);

        let quick_share = adw::SwitchRow::builder().title("Visible to Phones").build();
        let airdrop = adw::SwitchRow::builder()
            .title("AirDrop (Experimental)")
            .use_markup(false)
            .build();
        let visibility = adw::PreferencesGroup::new();
        visibility.add(&quick_share);
        visibility.add(&airdrop);

        let active_rows = List::new();
        let active = adw::PreferencesGroup::builder()
            .title("Active Transfers")
            .build();
        active.add(&active_rows.widget);

        let forget = gtk::Button::builder()
            .label("Cancel")
            .valign(gtk::Align::Center)
            .build();
        let dropped = adw::ActionRow::builder()
            .use_markup(false)
            .subtitle_lines(2)
            .build();
        dropped.add_prefix(&gtk::Image::from_icon_name("mail-attachment-symbolic"));
        dropped.add_suffix(&forget);
        let dropped_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_bottom(12)
            .build();
        dropped_list.append(&dropped);

        let device_rows = List::new();
        let no_devices = adw::StatusPage::builder()
            .icon_name("network-wireless-symbolic")
            .css_classes(["compact"])
            .build();
        let devices = adw::PreferencesGroup::new();
        devices.add(&dropped_list);
        devices.add(&device_rows.widget);
        devices.add(&no_devices);

        let recent_rows = List::new();
        let recent = adw::PreferencesGroup::builder()
            .title("Recent Transfers")
            .build();
        recent.add(&recent_rows.widget);

        let page = adw::PreferencesPage::new();
        for group in [&active, &visibility, &devices, &recent] {
            page.add(group);
        }

        let offline = adw::StatusPage::builder()
            .icon_name("network-offline-symbolic")
            .title("Connecting…")
            .build();
        let pages = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        pages.add_child(&offline);
        pages.add_child(&page);
        let problem = adw::Banner::builder()
            .button_label("Dismiss")
            .use_markup(false)
            .build();
        problem.connect_button_clicked(|banner| banner.set_revealed(false));

        let view = adw::ToolbarView::builder().content(&pages).build();
        view.add_top_bar(&header);
        view.add_top_bar(&problem);
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("PolyDrop")
            .default_width(480)
            .default_height(680)
            .width_request(360)
            .height_request(360)
            .content(&view)
            .build();

        let ui = Rc::new(Self {
            window,
            actions,
            data: RefCell::default(),
            preferences: RefCell::default(),
            updating: Cell::new(false),
            logo,
            computer,
            problem,
            pages,
            offline,
            visibility,
            quick_share,
            airdrop,
            active,
            active_rows,
            dropped,
            dropped_list,
            devices,
            device_rows,
            no_devices,
            recent,
            recent_rows,
        });
        ui.connect(app, &page, &forget);
        set_drawing(&ui.logo, LOGO);
        ui
    }

    fn connect(
        self: &Rc<Self>,
        app: &adw::Application,
        page: &adw::PreferencesPage,
        forget: &gtk::Button,
    ) {
        for (row, action) in [
            (&self.quick_share, Action::ShowFor as fn(u32) -> Action),
            (&self.airdrop, Action::ShowAirDrop),
        ] {
            let ui = self.clone();
            row.connect_active_notify(move |row| {
                if !ui.updating.get() {
                    ui.act(action(if row.is_active() { SHOW_SECONDS } else { 0 }));
                }
            });
        }
        let ui = self.clone();
        forget.connect_clicked(move |_| ui.set_dropped(Vec::new()));
        // A device takes the files that are dropped on it. The rest arrive here.
        let ui = self.clone();
        on_drop(page, move |paths| ui.set_dropped(paths));

        let preferences = gio::ActionEntry::builder("preferences")
            .activate({
                let ui = self.clone();
                move |_, _, _| ui.show_preferences()
            })
            .build();
        let about = gio::ActionEntry::builder("about")
            .activate(|window: &adw::ApplicationWindow, _, _| show_about(window))
            .build();
        self.window.add_action_entries([preferences, about]);
        app.set_accels_for_action("win.preferences", &["<Control>comma"]);
        app.set_accels_for_action("window.close", &["<Control>w", "<Control>q"]);
    }

    pub fn snapshot(&self) -> Snapshot {
        self.data.borrow().state.clone()
    }

    pub fn act(&self, action: Action) {
        self.problem.set_revealed(false);
        // The channel has no limit, so this only fails when the client is gone.
        if self.actions.try_send(action).is_err() {
            self.show_problem("PolyDrop has a problem. Restart it.");
        }
    }

    fn show_problem(&self, text: &str) {
        self.problem.set_title(text);
        self.problem.set_revealed(true);
    }

    fn apply(self: &Rc<Self>, update: Update) {
        match update {
            Update::State(state) => {
                let mut data = self.data.borrow_mut();
                data.speeds
                    .retain(|id, _| state.transfers.iter().any(|t| t.id == *id));
                data.state = state;
                drop(data);
                self.pages.set_visible_child(&self.page());
                self.refresh();
            }
            Update::Progress { id, done, speed } => {
                let mut data = self.data.borrow_mut();
                if let Some(t) = data.state.transfers.iter_mut().find(|t| t.id == id) {
                    t.done = done;
                }
                data.speeds.insert(id, speed);
                drop(data);
                self.refresh_transfers();
            }
            Update::Offline(reason) => {
                self.data.borrow_mut().dropped.clear();
                if let Some(preferences) = self.preferences.take() {
                    preferences.dialog.force_close();
                }
                self.computer.set_visible(false);
                self.offline.set_title("Service Not Running");
                self.offline
                    .set_description(Some(&glib::markup_escape_text(&reason)));
                self.pages.set_visible_child(&self.offline);
            }
            Update::Refused(reason) => {
                self.show_problem(&reason);
                // A switch may show what the service has just refused.
                self.refresh();
            }
        }
    }

    fn page(&self) -> gtk::Widget {
        self.pages.last_child().expect("the main page")
    }

    fn refresh(self: &Rc<Self>) {
        self.computer
            .set_label(&self.data.borrow().state.device_name);
        self.computer.set_visible(true);
        if let Some(preferences) = &*self.preferences.borrow() {
            preferences.update(&self.data.borrow().state);
        }
        self.refresh_visibility();
        self.refresh_transfers();
        self.refresh_devices();
    }

    fn refresh_visibility(&self) {
        let data = self.data.borrow();
        let state = &data.state;
        self.updating.set(true);
        for (row, enabled, now) in [
            (
                &self.quick_share,
                state.quick_share_enabled,
                Visibility::quick_share(state),
            ),
            (
                &self.airdrop,
                state.airdrop_enabled,
                Visibility::airdrop(state),
            ),
        ] {
            row.set_visible(enabled);
            row.set_active(now.on);
            row.set_sensitive(now.ready);
            row.set_subtitle(&now.detail);
        }
        self.visibility
            .set_visible(state.quick_share_enabled || state.airdrop_enabled);
        self.updating.set(false);
    }

    fn refresh_transfers(self: &Rc<Self>) {
        let data = self.data.borrow();
        // The newest comes first.
        let (over, running): (Vec<&Transfer>, Vec<_>) = data
            .state
            .transfers
            .iter()
            .rev()
            .partition(|t| t.state().is_over());
        for (group, rows, transfers) in [
            (&self.active, &self.active_rows, running),
            (&self.recent, &self.recent_rows, over),
        ] {
            rows.sync(
                &transfers,
                |t| t.id.as_str(),
                |t| TransferRow::new(self, &t.id),
                |row, t| row.update(t, data.speeds.get(&t.id).copied()),
            );
            group.set_visible(!transfers.is_empty());
        }
    }

    fn refresh_devices(self: &Rc<Self>) {
        let data = self.data.borrow();
        let choosing = !data.dropped.is_empty();
        self.updating.set(true);
        self.device_rows.sync(
            &by_device(&data.state.devices),
            |entries| entries[0].id.as_str(),
            |entries| DeviceRow::new(self, &entries[0].id),
            |row, entries| {
                let device = selected(entries, data.protocols.get(&entries[0].name));
                row.update(entries, device, choosing);
            },
        );
        self.updating.set(false);

        self.devices.set_title(if choosing {
            "Choose a Device"
        } else {
            "Nearby Devices"
        });
        self.dropped_list.set_visible(choosing);
        self.dropped.set_title(&match data.dropped.len() {
            1 => "Send 1 file".to_owned(),
            count => format!("Send {count} files"),
        });
        let names: Vec<_> = data
            .dropped
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| name.to_string_lossy())
            .collect();
        self.dropped.set_subtitle(&names.join(", "));

        let (title, text) = empty_hint(data.state.quick_share_enabled, data.state.airdrop_enabled);
        self.no_devices.set_visible(data.state.devices.is_empty());
        self.no_devices.set_title(title);
        self.no_devices.set_description(Some(text));
    }

    fn set_dropped(self: &Rc<Self>, paths: Vec<PathBuf>) {
        self.data.borrow_mut().dropped = paths;
        self.refresh_devices();
    }

    pub fn choose_protocol(self: &Rc<Self>, id: &str, at: u32) {
        if self.updating.get() {
            return;
        }
        let mut data = self.data.borrow_mut();
        let choice = data.device(id).and_then(|(entries, _)| {
            let entry = entries.get(at as usize)?;
            Some((entry.name.clone(), entry.protocol.clone()))
        });
        data.protocols.extend(choice);
        drop(data);
        self.refresh_devices();
    }

    /// Sends the dropped files, or asks for some.
    pub fn send_to(self: &Rc<Self>, id: &str) {
        let paths = std::mem::take(&mut self.data.borrow_mut().dropped);
        if !paths.is_empty() {
            self.send_paths(id, paths);
            return;
        }
        let (ui, id) = (self.clone(), id.to_owned());
        glib::spawn_future_local(async move {
            let dialog = gtk::FileDialog::builder()
                .title("Send Files")
                .accept_label("_Send")
                .build();
            // An error means that the user closed the dialog.
            if let Ok(files) = dialog.open_multiple_future(Some(&ui.window)).await {
                let paths: Vec<_> = files
                    .iter::<gio::File>()
                    .filter_map(|file| file.ok()?.path())
                    .collect();
                ui.send_paths(&id, paths);
            }
        });
    }

    pub fn send_paths(self: &Rc<Self>, id: &str, paths: Vec<PathBuf>) {
        let target = self.data.borrow().device(id).map(|(_, d)| d.clone());
        match target {
            _ if paths.is_empty() => {}
            Some(Device {
                problem: Some(problem),
                ..
            }) => self.show_problem(&problem),
            Some(device) => self.act(Action::Send(device.id, paths)),
            None => self.show_problem("That device is no longer nearby."),
        }
        self.set_dropped(Vec::new());
    }

    fn show_preferences(self: &Rc<Self>) {
        if self.preferences.borrow().is_some() || self.pages.visible_child() != Some(self.page()) {
            return;
        }
        let preferences = Preferences::new(self, &self.data.borrow().state);
        let ui = Rc::downgrade(self);
        preferences.dialog.connect_closed(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.preferences.take();
            }
        });
        let dialog = preferences.dialog.clone();
        self.preferences.replace(Some(preferences));
        dialog.present(Some(&self.window));
    }
}

fn show_about(window: &adw::ApplicationWindow) {
    adw::AboutDialog::builder()
        .application_name("PolyDrop")
        .application_icon(crate::ICON)
        .version(env!("CARGO_PKG_VERSION"))
        .website(env!("CARGO_PKG_REPOSITORY"))
        .license_type(gtk::License::Gpl30)
        .comments("Exchange files with nearby phones.\n\nQuick Share by asulwer/rquickshare. AirDrop by Owly.")
        .build()
        .present(Some(window));
}
