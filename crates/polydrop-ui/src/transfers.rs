//! Requests, running transfers and their results.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme, Icon, StyledExt, h_flex, v_flex};
use gpui_kit_assets::IconName;
use polydrop_dbus::{QUICK_SHARE, Transfer, TransferState, protocol_name};

use crate::client::Action;
use crate::window::{Window, card, clipped, heading};

fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= 1e9 {
        format!("{:.2} GB", bytes / 1e9)
    } else if bytes >= 1e6 {
        format!("{:.1} MB", bytes / 1e6)
    } else {
        format!("{:.0} KB", (bytes / 1e3).ceil())
    }
}

/// Whether a large file is still on Bluetooth, where it starts while the
/// computer joins the phone's own Wi-Fi. That speed says nothing about the rest.
fn is_switching(t: &Transfer, speed: u64) -> bool {
    t.protocol == QUICK_SHARE
        && !t.is_incoming()
        && t.size > 30_000_000
        && t.done < 5_000_000
        && speed < 1_000_000
}

/// One line that says what is going on and what to do about it.
fn status(t: &Transfer, speed: Option<u64>) -> String {
    let device = &t.device;
    match (t.state(), t.is_incoming()) {
        (TransferState::Waiting, true) => {
            format!("{device} wants to send {}.", size(t.size))
        }
        (TransferState::Waiting, false) => format!("Accept on {device}."),
        (TransferState::Transferring, _) => {
            if is_switching(t, speed.unwrap_or(0)) {
                return format!("Switching to {device}’s fast Wi-Fi…");
            }
            let mut line = format!("{} of {}", size(t.done), size(t.size));
            if let Some(speed) = speed.filter(|s| *s > 0) {
                line += &format!(", {}/s", size(speed));
            }
            line
        }
        (TransferState::Completed, true) => format!("Received from {device}, {}.", size(t.size)),
        (TransferState::Completed, false) => format!("Sent to {device}, {}.", size(t.size)),
        (state, _) => t.hint.clone().unwrap_or_else(|| {
            match state {
                TransferState::Declined => "Declined.",
                TransferState::Cancelled => "Cancelled.",
                TransferState::Expired => "Request expired.",
                _ => "It did not work. Try again.",
            }
            .into()
        }),
    }
}

fn comparison_code(t: &Transfer) -> Option<&str> {
    if t.state() == TransferState::Waiting {
        t.code.as_deref()
    } else {
        None
    }
}

impl Window {
    /// Keep requests and progress above discovery, with history below it.
    pub fn render_transfers(&self, cx: &mut Context<Self>) -> (Option<Div>, Option<Div>) {
        let mut active = None;
        let mut history = None;
        for transfer in self.state.transfers.iter().rev() {
            let (section, title) = if transfer.state().is_over() {
                (&mut history, "Recent transfers")
            } else {
                (&mut active, "Active transfers")
            };
            let rows = section.get_or_insert_with(|| v_flex().gap_2().child(heading(title)));
            rows.extend([self.render_transfer(transfer, cx)]);
        }
        (active, history)
    }

    fn render_transfer(&self, t: &Transfer, cx: &mut Context<Self>) -> AnyElement {
        let state = t.state();
        let button = |name: &str, label: &'static str| {
            Button::new(SharedString::from(format!("{name}-{}", t.id)))
                .cursor_pointer()
                .label(label)
        };
        let (accept, reject, cancel) = (t.id.clone(), t.id.clone(), t.id.clone());
        let asks = state == TransferState::Waiting && t.is_incoming();
        let percent = (t.done as f64 / t.size.max(1) as f64 * 100.) as f32;

        let theme = cx.theme();
        let (icon, color) = match state {
            TransferState::Failed => (IconName::CircleAlert, theme.danger),
            TransferState::Completed => (IconName::CircleCheck, theme.accent_foreground),
            TransferState::Cancelled | TransferState::Declined | TransferState::Expired => {
                (IconName::CircleX, theme.muted_foreground)
            }
            _ if t.is_incoming() => (IconName::ArrowDownLeft, theme.accent_foreground),
            _ => (IconName::ArrowUpRight, theme.accent_foreground),
        };

        card(cx)
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(icon).text_color(color))
                            .child(div().flex_1().min_w_0().font_semibold().child(clipped(
                                SharedString::from(format!("title-{}", t.id)),
                                t.title(),
                            )))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(protocol_name(&t.protocol).to_owned()),
                            ),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(status(t, self.speeds.get(&t.id).copied())),
                    )
                    .when_some(comparison_code(t), |this, code| {
                        this.child(
                            h_flex()
                                .gap_3()
                                .rounded_lg()
                                .px_3()
                                .py_2()
                                .bg(theme.accent)
                                .text_color(theme.accent_foreground)
                                .child(div().text_xl().font_semibold().child(code.to_owned()))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .child("Check that both devices show this code."),
                                ),
                        )
                    })
                    .when(state == TransferState::Transferring, |this| {
                        this.child(
                            Progress::new(SharedString::from(format!("progress-{}", t.id)))
                                .value(percent)
                                .accessibility_label(t.title()),
                        )
                    })
                    .when(asks, |this| {
                        this.child(
                            h_flex()
                                .gap_2()
                                .child(button("accept", "Accept").primary().on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.act(Action::Accept(accept.clone()), cx);
                                    },
                                )))
                                .child(button("reject", "Decline").on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.act(Action::Reject(reject.clone()), cx);
                                    },
                                ))),
                        )
                    })
                    .when(!asks && !state.is_over(), |this| {
                        this.child(h_flex().child(button("cancel", "Cancel").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.act(Action::Cancel(cancel.clone()), cx);
                            }),
                        )))
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(0), "0 KB");
        assert_eq!(size(1), "1 KB");
        assert_eq!(size(2_500_000), "2.5 MB");
        assert_eq!(size(1_500_000_000), "1.50 GB");
    }

    #[test]
    fn a_request_shows_the_code_to_compare() {
        let t = Transfer {
            direction: "incoming".into(),
            device: "Galaxy".into(),
            state: "waiting".into(),
            size: 1_000_000,
            code: Some("1234".into()),
            ..Default::default()
        };
        assert_eq!(status(&t, None), "Galaxy wants to send 1.0 MB.");
        assert_eq!(comparison_code(&t), Some("1234"));
        let mut outgoing = t;
        outgoing.direction = "outgoing".into();
        assert_eq!(comparison_code(&outgoing), Some("1234"));
        outgoing.state = "transferring".into();
        assert_eq!(comparison_code(&outgoing), None);
    }

    #[test]
    fn a_large_file_says_that_it_waits_for_the_fast_link() {
        let mut t = Transfer {
            protocol: QUICK_SHARE.into(),
            direction: "outgoing".into(),
            device: "Galaxy".into(),
            state: "transferring".into(),
            size: 100_000_000,
            done: 1_000_000,
            ..Default::default()
        };
        assert_eq!(
            status(&t, Some(150_000)),
            "Switching to Galaxy’s fast Wi-Fi…"
        );
        // Over the router, or once it has switched.
        assert_eq!(status(&t, Some(4_000_000)), "1.0 MB of 100.0 MB, 4.0 MB/s");
        t.done = 50_000_000;
        assert_eq!(status(&t, Some(150_000)), "50.0 MB of 100.0 MB, 150 KB/s");
        // A small file goes over whatever is there.
        t.size = 10_000_000;
        t.done = 1_000_000;
        assert_eq!(status(&t, Some(150_000)), "1.0 MB of 10.0 MB, 150 KB/s");
    }

    #[test]
    fn a_failure_shows_its_reason() {
        let t = Transfer {
            state: "failed".into(),
            hint: Some("The connection was lost.".into()),
            ..Default::default()
        };
        assert_eq!(status(&t, None), "The connection was lost.");
    }
}
