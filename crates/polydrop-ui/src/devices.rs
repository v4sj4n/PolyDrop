//! The visibility control and the list of nearby devices.

use gpui::{
    AnyElement, Context, ExternalPaths, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, StyledExt, h_flex, v_flex};
use polydrop_dbus::Device;

use crate::browser::{Browser, Purpose};
use crate::client::Action;
use crate::window::{Window, card, heading, now};

const SHOW_SECONDS: u32 = 10 * 60;

fn time_left(seconds: u64) -> String {
    match seconds.div_ceil(60) {
        0 | 1 => "less than a minute".into(),
        minutes => format!("{minutes} minutes"),
    }
}

impl Window {
    pub fn render_visibility(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let left = self.state.visible_until.saturating_sub(now());
        let visible = left > 0;
        let (title, detail) = if visible {
            (
                format!("Visible as \"{}\"", self.state.device_name),
                format!("Phones can find this computer for {}.", time_left(left)),
            )
        } else {
            (
                "Hidden".into(),
                "Turn on visibility to receive files from a phone.".into(),
            )
        };
        let button = if visible {
            Button::new("hide").label("Hide")
        } else {
            Button::new("show").primary().label("Show for 10 minutes")
        };
        card(cx).child(
            h_flex()
                .gap_3()
                .flex_wrap()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_semibold().child(title))
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(detail),
                        ),
                )
                .child(button.on_click(cx.listener(move |this, _, _, cx| {
                    let seconds = if visible { 0 } else { SHOW_SECONDS };
                    this.act(Action::ShowFor(seconds), cx);
                }))),
        )
    }

    pub fn render_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self
            .state
            .devices
            .iter()
            .map(|d| self.render_device(d, cx))
            .collect();
        v_flex()
            .gap_2()
            .child(heading("Nearby devices"))
            .when(rows.is_empty(), |this| {
                this.child(
                    card(cx).child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                "Looking for phones. Open Quick Share on the phone, let everyone \
                                 find it, and use the same Wi-Fi network.",
                            ),
                    ),
                )
            })
            .children(rows)
    }

    fn render_device(&self, device: &Device, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let target = theme.drop_target;
        let dropped_on = device.id.clone();
        let chosen = device.clone();
        card(cx)
            .id(SharedString::from(format!("device-{}", device.id)))
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(target))
            .on_drop(cx.listener(move |this, files: &ExternalPaths, _, cx| {
                this.act(Action::Send(dropped_on.clone(), files.paths().to_vec()), cx);
            }))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_semibold().truncate().child(device.name.clone()))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("Quick Share. Drop files here to send them."),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("choose-{}", device.id)))
                            .small()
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
