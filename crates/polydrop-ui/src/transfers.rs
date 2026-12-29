//! Requests, running transfers and their results.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme, Icon, StyledExt, h_flex, v_flex};
use gpui_kit_assets::IconName;
use polydrop_client::{Action, comparison_code, status};
use polydrop_dbus::{Transfer, TransferState, protocol_name};

use crate::window::{Window, card, clipped, heading};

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
