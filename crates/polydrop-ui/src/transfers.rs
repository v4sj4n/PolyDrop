//! Requests, running transfers and their results.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme, Sizable, StyledExt, h_flex, v_flex};
use polydrop_dbus::{Transfer, TransferState};

use crate::client::Action;
use crate::window::{Window, card, heading};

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

/// One line that says what is going on and what to do about it.
fn status(t: &Transfer, speed: Option<u64>) -> String {
    let device = &t.device;
    let compare = |t: &Transfer| match &t.code {
        Some(code) => format!(" Check that both show the code {code}."),
        None => String::new(),
    };
    match (t.state(), t.is_incoming()) {
        (TransferState::Waiting, true) => {
            format!("{device} wants to send {}.{}", size(t.size), compare(t))
        }
        (TransferState::Waiting, false) => format!("Accept it on {device}.{}", compare(t)),
        (TransferState::Transferring, _) => {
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
                _ => "It did not work. Try again.",
            }
            .into()
        }),
    }
}

impl Window {
    pub fn render_transfers(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Newest first.
        let rows: Vec<_> = self
            .state
            .transfers
            .iter()
            .rev()
            .map(|t| self.render_transfer(t, cx))
            .collect();
        v_flex().gap_2().when(!rows.is_empty(), |this| {
            this.child(heading("Transfers")).children(rows)
        })
    }

    fn render_transfer(&self, t: &Transfer, cx: &mut Context<Self>) -> AnyElement {
        let state = t.state();
        let button = |name: &str, label: &'static str| {
            Button::new(SharedString::from(format!("{name}-{}", t.id)))
                .small()
                .label(label)
        };
        let (accept, reject, cancel) = (t.id.clone(), t.id.clone(), t.id.clone());
        let asks = state == TransferState::Waiting && t.is_incoming();
        let percent = (t.done as f64 / t.size.max(1) as f64 * 100.) as f32;

        card(cx)
            .child(
                v_flex()
                    .gap_2()
                    .child(div().font_semibold().truncate().child(t.title()))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(status(t, self.speeds.get(&t.id).copied())),
                    )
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
        assert_eq!(
            status(&t, None),
            "Galaxy wants to send 1.0 MB. Check that both show the code 1234."
        );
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
