//! The visibility control and the list of nearby devices.

mod platform;

use gpui::{
    AnyElement, Context, ExternalPaths, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, div, prelude::FluentBuilder, px, rgb, svg,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Disableable, Icon, StyledExt, h_flex, v_flex};
use gpui_kit_assets::IconName;
use polydrop_dbus::{Device, protocol_name};

use crate::browser::{Browser, Purpose};
use crate::client::Action;
use crate::theme::{AQUA, PANEL, PANEL_DETAIL, PANEL_TEXT};
use crate::window::{Window, card, clipped, heading, now};

const SHOW_SECONDS: u32 = 10 * 60;

fn time_left(seconds: u64) -> String {
    match seconds.div_ceil(60) {
        0 | 1 => "less than a minute".into(),
        minutes => format!("{minutes} minutes"),
    }
}

/// What to show while no device is listed: a title and how to get one.
fn empty_hint(quick_share: bool, airdrop: bool) -> (&'static str, &'static str) {
    match (quick_share, airdrop) {
        (true, false) => (
            "Looking for devices…",
            "On your phone, open Quick Share and set visibility to Everyone. \
             Use the same Wi-Fi network on both devices.",
        ),
        (true, true) => (
            "Looking for devices…",
            "Android: open Quick Share, set visibility to Everyone and use the same Wi-Fi. \
             Apple: start AirDrop above and set the device to Everyone for 10 Minutes.",
        ),
        (false, true) => (
            "No devices yet",
            "Start AirDrop above, then set the other device to Everyone for 10 Minutes.",
        ),
        (false, false) => (
            "Sharing is off",
            "Turn on Quick Share or AirDrop in Settings.",
        ),
    }
}

fn device_icon(icon: Icon, size: f32, cx: &gpui::App) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(cx.theme().accent)
        .child(
            icon.size(px(size / 2.))
                .text_color(cx.theme().accent_foreground),
        )
}

impl Window {
    pub fn render_visibility(&self, show_art: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let left = self.state.visible_until.saturating_sub(now());
        let visible = left > 0;
        let (title, detail, label, icon) = if visible {
            (
                "Visible",
                format!(
                    "Nearby phones can find this computer for {}.",
                    time_left(left)
                ),
                "Hide now",
                IconName::EyeOff,
            )
        } else {
            (
                "Hidden",
                "Make this computer visible to receive files.".into(),
                "Show for 10 minutes",
                IconName::Eye,
            )
        };

        h_flex()
            .w_full()
            .p_5()
            .rounded(px(20.))
            .bg(rgb(PANEL))
            .text_color(rgb(PANEL_TEXT))
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .items_start()
                    .when(self.state.airdrop_enabled, |view| {
                        view.child(div().text_sm().child("Quick Share"))
                    })
                    .child(div().text_3xl().font_semibold().child(title))
                    .child(
                        div()
                            .w_full()
                            .text_sm()
                            .text_color(rgb(PANEL_DETAIL))
                            .child(detail),
                    )
                    .child(
                        div().mt_4().child(
                            Button::new("visibility")
                                .cursor_pointer()
                                .primary()
                                .rounded(px(18.))
                                .icon(icon)
                                .label(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.act(
                                        Action::ShowFor(if visible { 0 } else { SHOW_SECONDS }),
                                        cx,
                                    );
                                })),
                        ),
                    ),
            )
            .when(show_art, |this| {
                this.child(
                    svg()
                        .data(include_bytes!("../assets/plane.svg"))
                        .size(px(140.))
                        .flex_shrink_0()
                        .text_color(rgb(AQUA)),
                )
            })
    }

    pub fn render_dropped_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.dropped_files.len();
        let title = if count == 1 {
            "Send 1 file".to_owned()
        } else {
            format!("Send {count} files")
        };
        let names = self
            .dropped_files
            .iter()
            .map(|path| {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
            })
            .collect::<Vec<_>>()
            .join(", ");
        h_flex()
            .gap_3()
            .p_4()
            .rounded(cx.theme().radius_lg)
            .bg(cx.theme().accent)
            .child(Icon::new(IconName::Send).text_color(cx.theme().accent_foreground))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_semibold().child(title))
                    .child(div().text_sm().child(clipped("dropped-files", names))),
            )
            .child(
                Button::new("cancel-drop")
                    .cursor_pointer()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dropped_files.clear();
                        cx.notify();
                    })),
            )
    }

    fn render_airdrop(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let left = self.state.airdrop_until.saturating_sub(now());
        let (detail, button, seconds) = match self.state.airdrop_status.as_str() {
            "starting" => (
                "Starting the radio. This can take a few minutes.".into(),
                "Cancel",
                0,
            ),
            "stopping" => ("Stopping the radio…".into(), "", 0),
            "" if left > 0 => (
                format!(
                    "Visible for {}. Set the other device to Everyone for 10 Minutes. Hiding stops transfers.",
                    time_left(left)
                ),
                "Hide now",
                0,
            ),
            "" => (
                "Hidden. Show this Mac to everyone nearby and look for Apple devices.".into(),
                "Show & search for 10 min",
                SHOW_SECONDS,
            ),
            problem => (problem.to_owned(), "Retry for 10 min", SHOW_SECONDS),
        };
        card(cx).child(
            v_flex()
                .items_start()
                .gap_2()
                .child(heading("AirDrop · Experimental"))
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(detail),
                )
                .when(!button.is_empty(), |view| {
                    view.child(
                        Button::new("airdrop-visibility")
                            .cursor_pointer()
                            .label(button)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.act(Action::ShowAirDrop(seconds), cx)
                            })),
                    )
                }),
        )
    }

    pub fn render_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let choosing = !self.dropped_files.is_empty();
        let (quick_share, airdrop) = (self.state.quick_share_enabled, self.state.airdrop_enabled);
        let (empty_title, empty_text) = empty_hint(quick_share, airdrop);
        v_flex()
            .gap_2()
            .when(self.state.airdrop_enabled, |view| {
                view.child(self.render_airdrop(cx))
            })
            .child(heading(if choosing {
                "Choose a device"
            } else {
                "Nearby devices"
            }))
            .when(self.state.devices.is_empty(), |this| {
                this.child(
                    v_flex()
                        .items_center()
                        .text_center()
                        .px_4()
                        .py_6()
                        .gap_2()
                        .child(device_icon(Icon::new(IconName::Radar), 56., cx))
                        .child(div().mt_1().font_semibold().child(empty_title))
                        .when(!choosing && (quick_share || airdrop), |this| {
                            this.child(div().text_sm().child("Drop files here while you wait."))
                        })
                        .child(
                            div()
                                .max_w(px(300.))
                                .text_sm()
                                .text_color(muted)
                                .child(empty_text),
                        ),
                )
            })
            .children(self.state.devices.iter().map(|d| self.render_device(d, cx)))
    }

    fn render_device(&self, device: &Device, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let target = theme.drop_target;
        let outline = theme.accent_foreground;
        let dropped_on = device.id.clone();
        let chosen = device.clone();
        let icon = platform::icon(device);
        let protocol = protocol_name(&device.protocol);
        let choosing = !self.dropped_files.is_empty();
        let blocked = device.problem.is_some();
        let detail = if let Some(problem) = &device.problem {
            format!("{protocol} · {problem}")
        } else if choosing {
            protocol.to_owned()
        } else {
            format!("{protocol} · Drop files here")
        };
        card(cx)
            .px_3()
            .id(SharedString::from(format!("device-{}", device.id)))
            .when(!blocked, |card| {
                card.drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.bg(target).border_color(outline)
                })
                .on_drop(cx.listener(
                    move |this, files: &ExternalPaths, _, cx| {
                        if !files.paths().is_empty() {
                            this.dropped_files.clear();
                            this.act(Action::Send(dropped_on.clone(), files.paths().to_vec()), cx);
                        }
                    },
                ))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(device_icon(icon, 40., cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_semibold()
                                    .child(clipped("device-name", device.name.clone())),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(detail),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("choose-{}", device.id)))
                            .cursor_pointer()
                            .label(if choosing { "Send" } else { "Choose files" })
                            .disabled(blocked)
                            .when(choosing, |button| button.primary())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if choosing {
                                    let paths = std::mem::take(&mut this.dropped_files);
                                    if !paths.is_empty() {
                                        this.act(Action::Send(chosen.id.clone(), paths), cx);
                                    }
                                } else {
                                    this.browser =
                                        Some(Browser::new(Purpose::SendTo(chosen.clone())));
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_is_rounded_up() {
        assert_eq!(time_left(600), "10 minutes");
        assert_eq!(time_left(541), "10 minutes");
        assert_eq!(time_left(61), "2 minutes");
        assert_eq!(time_left(5), "less than a minute");
    }
}
