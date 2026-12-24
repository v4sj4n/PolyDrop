//! The visibility control and the list of nearby devices.

use gpui::{
    AnyElement, Context, ExternalPaths, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, div, prelude::FluentBuilder, px, rgb, svg,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Icon, StyledExt, h_flex, v_flex};
use gpui_kit_assets::IconName;
use polydrop_dbus::Device;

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

fn device_icon(icon: IconName, size: f32, cx: &gpui::App) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(cx.theme().accent)
        .child(
            Icon::new(icon)
                .size(px(size / 2.))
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

    pub fn render_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .gap_2()
            .child(heading("Nearby devices"))
            .when(self.state.devices.is_empty(), |this| {
                this.child(
                    v_flex()
                        .items_center()
                        .text_center()
                        .px_4()
                        .py_6()
                        .gap_2()
                        .child(device_icon(IconName::Radar, 56., cx))
                        .child(div().mt_1().font_semibold().child("Looking for devices…"))
                        .child(
                            div()
                                .max_w(px(300.))
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(
                                    "On your phone, open Quick Share and set visibility to Everyone. \
                                     Use the same Wi-Fi network on both devices.",
                                ),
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
        let icon = match device.kind.as_str() {
            "laptop" => IconName::Laptop,
            "tablet" => IconName::Tablet,
            "phone" => IconName::Smartphone,
            _ => IconName::Radio,
        };
        card(cx)
            .px_3()
            .id(SharedString::from(format!("device-{}", device.id)))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.bg(target).border_color(outline)
            })
            .on_drop(cx.listener(move |this, files: &ExternalPaths, _, cx| {
                this.act(Action::Send(dropped_on.clone(), files.paths().to_vec()), cx);
            }))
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
                                    .child("Drop files here"),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("choose-{}", device.id)))
                            .label("Choose files")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.browser = Some(Browser::new(Purpose::SendTo(chosen.clone())));
                                cx.notify();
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
