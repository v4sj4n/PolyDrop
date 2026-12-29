//! One row for a nearby device, and one for a transfer.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use polydrop_client::{Action, Platform, comparison_code, status};
use polydrop_dbus::{Device, Transfer, TransferState, protocol_name};

use crate::list::Row;
use crate::window::Ui;

pub struct DeviceRow {
    row: adw::ActionRow,
    icon: gtk::Image,
    protocols: gtk::DropDown,
    send: gtk::Button,
}

impl Row for DeviceRow {
    fn widget(&self) -> &gtk::Widget {
        self.row.upcast_ref()
    }
}

/// Files that were dropped here. One that is not on this computer has no path.
pub fn on_drop(
    widget: &impl IsA<gtk::Widget>,
    dropped: impl Fn(Vec<std::path::PathBuf>) + 'static,
) {
    let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    target.connect_drop(move |_, value, _, _| {
        let Ok(files) = value.get::<gdk::FileList>() else {
            return false;
        };
        let paths: Vec<_> = files.files().iter().filter_map(|f| f.path()).collect();
        let any = !paths.is_empty();
        if any {
            dropped(paths);
        }
        any
    });
    widget.add_controller(target);
}

impl DeviceRow {
    /// `id` is the first entry of a device, from `by_device`.
    pub fn new(ui: &Rc<Ui>, id: &str) -> Self {
        let icon = gtk::Image::builder().pixel_size(24).build();
        let send = gtk::Button::builder().valign(gtk::Align::Center).build();
        let protocols = gtk::DropDown::builder()
            .valign(gtk::Align::Center)
            .tooltip_text("Send with")
            .build();
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title_lines(1)
            .activatable_widget(&send)
            .build();
        row.add_prefix(&icon);
        row.add_suffix(&protocols);
        row.add_suffix(&send);

        let (this, device) = (ui.clone(), id.to_owned());
        send.connect_clicked(move |_| this.send_to(&device));
        let (this, device) = (ui.clone(), id.to_owned());
        protocols
            .connect_selected_notify(move |list| this.choose_protocol(&device, list.selected()));
        let (this, device) = (ui.clone(), id.to_owned());
        on_drop(&row, move |paths| this.send_paths(&device, paths));
        Self {
            row,
            icon,
            protocols,
            send,
        }
    }

    /// `choosing` is set while dropped files wait for a device.
    pub fn update(&self, entries: &[&Device], device: &Device, choosing: bool) {
        self.row.set_title(&device.name);
        // Not every protocol tells what kind of device it is.
        let known = entries.iter().find(|d| d.kind != "unknown");
        self.set_icon(Platform::of(known.unwrap_or(&device)));

        let several = entries.len() > 1;
        self.protocols.set_visible(several);
        if several {
            let names: Vec<_> = entries.iter().map(|d| protocol_name(&d.protocol)).collect();
            let shown = self.protocols.model().map_or(0, |m| m.n_items());
            if shown != names.len() as u32 {
                self.protocols
                    .set_model(Some(&gtk::StringList::new(&names)));
            }
            let at = entries.iter().position(|d| d.id == device.id).unwrap_or(0);
            self.protocols.set_selected(at as u32);
        }

        let detail = match &device.problem {
            Some(problem) => problem,
            None if several => "Drop files here",
            None => protocol_name(&device.protocol),
        };
        self.row.set_subtitle(detail);
        self.send.set_sensitive(device.problem.is_none());
        self.send.set_label(if choosing { "Send" } else { "Send…" });
        self.send
            .set_tooltip_text((!choosing).then_some("Choose files"));
        if choosing {
            self.send.add_css_class("suggested-action");
        } else {
            self.send.remove_css_class("suggested-action");
        }
    }

    fn set_icon(&self, platform: Platform) {
        let Some(svg) = platform.svg() else {
            self.icon.set_icon_name(Some("computer-symbolic"));
            return;
        };
        set_drawing(&self.icon, svg);
    }
}

/// Shows a white drawing in the color of the text. Some have lines, which symbolic
/// icons cannot recolor.
pub fn set_drawing(image: &gtk::Image, svg: &[u8]) {
    let ink = if adw::StyleManager::default().is_dark() {
        "white"
    } else {
        "#2e3436"
    };
    let svg = String::from_utf8_lossy(svg).replace("white", ink);
    let bytes = glib::Bytes::from_owned(svg.into_bytes());
    image.set_from_gicon(&gio::BytesIcon::new(&bytes));
}

pub struct TransferRow {
    row: gtk::ListBoxRow,
    icon: gtk::Image,
    title: gtk::Label,
    protocol: gtk::Label,
    status: gtk::Label,
    code_box: gtk::Box,
    code: gtk::Label,
    progress: gtk::ProgressBar,
    buttons: gtk::Box,
    accept: gtk::Button,
    decline: gtk::Button,
    cancel: gtk::Button,
}

impl Row for TransferRow {
    fn widget(&self) -> &gtk::Widget {
        self.row.upcast_ref()
    }
}

impl TransferRow {
    pub fn new(ui: &Rc<Ui>, id: &str) -> Self {
        let icon = gtk::Image::new();
        let title = gtk::Label::builder()
            .xalign(0.)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .css_classes(["heading"])
            .build();
        let protocol = gtk::Label::builder()
            .css_classes(["dimmed", "dim-label", "caption"])
            .build();
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        top.append(&icon);
        top.append(&title);
        top.append(&protocol);

        let status = gtk::Label::builder()
            .xalign(0.)
            .wrap(true)
            .css_classes(["dimmed", "dim-label"])
            .build();
        let code = gtk::Label::builder()
            .css_classes(["polydrop-code", "accent"])
            .build();
        let compare = gtk::Label::builder()
            .label("Check that both devices show this code.")
            .xalign(0.)
            .hexpand(true)
            .wrap(true)
            .build();
        let code_box = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        code_box.append(&code);
        code_box.append(&compare);
        let progress = gtk::ProgressBar::builder().margin_top(4).build();

        let button = |label: &str, action: fn(String) -> Action| {
            let button = gtk::Button::with_label(label);
            let (ui, id) = (ui.clone(), id.to_owned());
            button.connect_clicked(move |_| ui.act(action(id.clone())));
            button
        };
        let decline = button("Decline", Action::Reject);
        let accept = button("Accept", Action::Accept);
        accept.add_css_class("suggested-action");
        let cancel = button("Cancel", Action::Cancel);
        let buttons = gtk::Box::builder()
            .spacing(8)
            .halign(gtk::Align::End)
            .margin_top(4)
            .build();
        buttons.append(&cancel);
        buttons.append(&decline);
        buttons.append(&accept);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&top);
        content.append(&status);
        content.append(&code_box);
        content.append(&progress);
        content.append(&buttons);
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .focusable(false)
            .child(&content)
            .build();
        Self {
            row,
            icon,
            title,
            protocol,
            status,
            code_box,
            code,
            progress,
            buttons,
            accept,
            decline,
            cancel,
        }
    }

    pub fn update(&self, t: &Transfer, speed: Option<u64>) {
        let state = t.state();
        let asks = state == TransferState::Waiting && t.is_incoming();
        self.icon.set_icon_name(Some(match state {
            TransferState::Failed => "dialog-warning-symbolic",
            TransferState::Completed => "object-select-symbolic",
            TransferState::Cancelled | TransferState::Declined | TransferState::Expired => {
                "window-close-symbolic"
            }
            _ if t.is_incoming() => "folder-download-symbolic",
            _ => "document-send-symbolic",
        }));
        let title = t.title();
        self.title.set_label(&title);
        self.title.set_tooltip_text(Some(&t.files.join("\n")));
        self.protocol.set_label(protocol_name(&t.protocol));
        self.status.set_label(&status(t, speed));
        let code = comparison_code(t);
        self.code.set_label(code.unwrap_or_default());
        self.code_box.set_visible(code.is_some());
        self.progress
            .set_visible(state == TransferState::Transferring);
        self.progress
            .set_fraction((t.done as f64 / t.size.max(1) as f64).min(1.));
        self.accept.set_visible(asks);
        self.decline.set_visible(asks);
        self.cancel.set_visible(!asks);
        self.buttons.set_visible(!state.is_over());
    }
}
