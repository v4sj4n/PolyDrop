//! The one window: it shows the service's state and draws everything itself, so
//! it looks the same on every desktop and window manager.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use gpui::{
    App, Context, Decorations, Div, ExternalPaths, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, svg,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{
    ActiveTheme, Icon, Sizable, StyledExt, TitleBar, h_flex, tooltip::Tooltip, v_flex,
};
use gpui_kit_assets::IconName;

use crate::browser::Browser;
use crate::settings::Settings;
use polydrop_client::{Action, Snapshot, Update};

pub struct Window {
    pub state: Snapshot,
    /// Bytes per second of the running transfers, by transfer ID.
    pub speeds: HashMap<String, u64>,
    /// Open while the user chooses files.
    pub browser: Option<Browser>,
    /// Files dropped outside a device card, waiting for a recipient.
    pub dropped_files: Vec<PathBuf>,
    /// How to send to a device that is listed for both protocols, by its name.
    pub protocols: HashMap<String, String>,
    /// Open while the settings page is shown.
    pub settings: Option<Settings>,
    /// Why the service cannot be reached, which hides everything else.
    offline: Option<String>,
    /// The last thing that did not work.
    problem: Option<String>,
    actions: Sender<Action>,
}

impl Window {
    pub fn new(actions: Sender<Action>, updates: Receiver<Update>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let shown = this.update(cx, |this, cx| {
                    this.apply(update);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        })
        .detach();
        // The remaining time of visibility changes without any update.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let ticked = this.update(cx, |this, cx| {
                    if this.state.visible_until > 0 || this.state.airdrop_until > 0 {
                        cx.notify();
                    }
                });
                if ticked.is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            state: Snapshot::default(),
            speeds: HashMap::new(),
            browser: None,
            dropped_files: Vec::new(),
            protocols: HashMap::new(),
            settings: None,
            offline: Some("Connecting to the PolyDrop service.".into()),
            problem: None,
            actions,
        }
    }

    fn apply(&mut self, update: Update) {
        match update {
            Update::State(state) => {
                self.speeds
                    .retain(|id, _| state.transfers.iter().any(|t| t.id == *id));
                self.state = state;
                self.offline = None;
            }
            Update::Progress { id, done, speed } => {
                if let Some(t) = self.state.transfers.iter_mut().find(|t| t.id == id) {
                    t.done = done;
                }
                self.speeds.insert(id, speed);
            }
            Update::Offline(reason) => {
                self.offline = Some(reason);
                self.browser = None;
                self.dropped_files.clear();
            }
            Update::Refused(reason) => self.problem = Some(reason),
        }
    }

    pub fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        self.problem = None;
        // The channel has no limit, so this only fails when the client is gone.
        if self.actions.try_send(action).is_err() {
            self.problem = Some("PolyDrop has a problem. Restart it.".into());
        }
        cx.notify();
    }

    fn render_problem(&self, problem: &str, cx: &mut Context<Self>) -> impl IntoElement {
        card(cx).border_color(cx.theme().danger).child(
            h_flex()
                .gap_3()
                .child(div().flex_1().min_w_0().text_sm().child(problem.to_owned()))
                .child(
                    Button::new("dismiss")
                        .cursor_pointer()
                        .small()
                        .ghost()
                        .label("Dismiss")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.problem = None;
                            cx.notify();
                        })),
                ),
        )
    }
}

impl Render for Window {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let page = v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            // Some desktops and window managers draw a title bar, and others do not.
            .when(
                matches!(window.window_decorations(), Decorations::Client { .. }),
                |page| {
                    page.child(
                        TitleBar::new().child(
                            h_flex()
                                .gap_2()
                                .child(
                                    svg()
                                        .data(polydrop_client::LOGO)
                                        .size(px(20.))
                                        .text_color(theme.accent_foreground),
                                )
                                .child(div().text_sm().font_semibold().child("PolyDrop")),
                        ),
                    )
                },
            );

        if let Some(reason) = &self.offline {
            return page.child(
                v_flex()
                    .flex_1()
                    .p_6()
                    .gap_3()
                    .items_center()
                    .justify_center()
                    .text_center()
                    .child(
                        Icon::new(IconName::RadioTower)
                            .size(px(36.))
                            .text_color(theme.accent_foreground),
                    )
                    .child(heading("PolyDrop"))
                    .child(
                        div()
                            .max_w(px(340.))
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(reason.clone()),
                    ),
            );
        }
        if let Some(browser) = &self.browser {
            return page.child(self.render_browser(browser, cx));
        }
        // A tiling window manager can make the window very wide.
        let content = v_flex()
            .w_full()
            .max_w(px(640.))
            .mx_auto()
            .px_5()
            .pt_4()
            .pb_5()
            .gap_5()
            .when_some(self.problem.clone(), |this, problem| {
                this.child(self.render_problem(&problem, cx))
            });
        if let Some(settings) = &mut self.settings {
            settings.sync_name(&self.state.device_name, window, cx);
        }
        if let Some(settings) = &self.settings {
            return page.child(scrolling(
                "settings-page",
                content.child(self.render_settings(settings, cx)),
            ));
        }
        // GPUI delivers a drop to the innermost target first. A device card
        // consumes its own drop, leaving only unaddressed files for the page.
        let page = page
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().drop_target))
            .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| {
                if !files.paths().is_empty() {
                    this.problem = None;
                    this.dropped_files = files.paths().to_vec();
                    cx.notify();
                }
            }));
        let (active, history) = self.render_transfers(cx);
        if !self.dropped_files.is_empty() {
            return page.child(scrolling(
                "recipient",
                content
                    .child(self.render_dropped_files(cx))
                    .child(self.render_devices(cx))
                    .children(active),
            ));
        }
        let size = window.viewport_size();
        let visibility = self
            .state
            .quick_share_enabled
            .then(|| self.render_visibility(size.width >= px(420.), cx));
        // In a short window, keep the incoming code and decision buttons in view.
        let content = if size.height < px(540.) {
            content.children(active).children(visibility)
        } else {
            content.children(visibility).children(active)
        };
        page.child(scrolling(
            "content",
            content.child(self.render_devices(cx)).children(history),
        ))
        .child(self.render_footer(cx))
    }
}

fn scrolling(id: &'static str, content: Div) -> impl IntoElement {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(content)
}

pub fn card(cx: &App) -> Div {
    div()
        .w_full()
        .p_4()
        .bg(cx.theme().group_box)
        .rounded(cx.theme().radius_lg)
        .border_1()
        .border_color(cx.theme().border)
}

pub fn heading(text: &'static str) -> Div {
    div().text_lg().font_semibold().child(text)
}

/// Keep names and paths readable on narrow windows.
pub fn clipped(id: impl Into<gpui::ElementId>, text: String) -> impl IntoElement {
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .child(text.clone())
        .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
}
