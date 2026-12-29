//! The settings page. The service stores every setting.

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Subscription,
    div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit_assets::IconName;

use crate::browser::{Browser, Purpose};
use crate::window::{Window, card, clipped, heading};
use polydrop_client::Action;

/// Open while the settings page is shown.
pub struct Settings {
    name: Entity<InputState>,
    shown: String,
    submitted: Option<String>,
    _enter: Subscription,
}

impl Settings {
    pub fn new(name: &str, window: &mut gpui::Window, cx: &mut Context<Window>) -> Self {
        let shown = name.to_owned();
        let name = SharedString::from(shown.clone());
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let _enter = cx.subscribe(&name, |this: &mut Window, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_name(cx);
            }
        });
        Self {
            name,
            _enter,
            shown,
            submitted: None,
        }
    }

    pub fn sync_name(
        &mut self,
        current: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Window>,
    ) {
        if current == self.shown {
            return;
        }
        let draft = self.name.read(cx).value().to_string();
        if draft == self.shown || self.submitted.as_ref() == Some(&draft) {
            self.name.update(cx, |input, cx| {
                input.set_value(current.to_owned(), window, cx)
            });
        }
        self.shown = current.to_owned();
        self.submitted = None;
    }
}

impl Window {
    fn save_name(&mut self, cx: &mut Context<Self>) {
        if let Some(settings) = &mut self.settings {
            let name = settings.name.read(cx).value().to_string();
            settings.submitted = Some(name.clone());
            self.act(Action::SetDeviceName(name), cx);
        }
    }

    pub fn render_settings(
        &self,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let note = |text: String| div().text_sm().text_color(muted).child(text);
        v_flex()
            .gap_5()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_2xl().font_semibold().child("Settings"))
                    .child(
                        Button::new("close-settings")
                            .cursor_pointer()
                            .ghost()
                            .icon(IconName::ArrowLeft)
                            .label("Back")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(heading("Device name"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&settings.name)
                                        .aria_label("Name shown to other devices"),
                                ),
                            )
                            .child(
                                Button::new("save-name")
                                    .cursor_pointer()
                                    .primary()
                                    .label("Save")
                                    .on_click(cx.listener(|this, _, _, cx| this.save_name(cx))),
                            ),
                    )
                    .child(note(format!(
                        "Shown as “{}”. Leave blank to use the computer’s name.",
                        self.state.device_name
                    ))),
            )
            .child(
                v_flex().gap_2()
                    .child(h_flex().justify_between()
                        .child(heading("Quick Share"))
                        .child(Switch::new("quick-share")
                            .cursor_pointer()
                            .accessibility_label("Enable Quick Share")
                            .color(cx.theme().accent_foreground)
                            .checked(self.state.quick_share_enabled)
                            .on_change(cx.listener(|this, on: &bool, _, cx| this.act(Action::SetQuickShare(*on), cx)))))
                    .child(note("Exchange files with Android phones on the same Wi-Fi. A large file to a phone on 2.4 GHz goes over the phone’s own Wi-Fi: this computer joins it for about 10 seconds, then returns to its network. Turning Quick Share off hides this computer and stops its transfers.".into())),
            )
            .child(
                v_flex().gap_2()
                    .child(h_flex().justify_between()
                        .child(heading("Allow Wi-Fi-only protection on hotspots"))
                        .child(Switch::new("allow-unencrypted-hotspot")
                            .cursor_pointer()
                            .accessibility_label("Allow Wi-Fi-only protection on hotspots")
                            .color(cx.theme().accent_foreground)
                            .checked(self.state.allow_unencrypted_hotspot)
                            .on_change(cx.listener(|this, on: &bool, _, cx| this.act(Action::SetAllowUnencryptedHotspot(*on), cx)))))
                    .child(note("If the phone offers a hotspot, allow it to use Wi-Fi protection alone. This reduces security. It does not force a hotspot or change LAN encryption.".into())),
            )
            .child(
                v_flex().gap_2()
                    .child(h_flex().justify_between()
                        .child(heading("AirDrop · Experimental"))
                        .when(self.state.airdrop_problem.is_none() || self.state.airdrop_enabled, |row| {
                            row.child(Switch::new("airdrop")
                                .cursor_pointer()
                                .accessibility_label("Enable experimental AirDrop")
                                .color(cx.theme().accent_foreground)
                                .checked(self.state.airdrop_enabled)
                                .on_change(cx.listener(|this, on: &bool, _, cx| this.act(Action::SetAirDrop(*on), cx))))
                        }))
                    .child(note(self.state.airdrop_problem.clone().unwrap_or_else(||
                        "Adds a separate 10-minute control for Apple devices. Starting AirDrop makes this Mac visible to everyone nearby and may slow Wi-Fi. Galaxy phones leave their Wi-Fi meanwhile, so use Quick Share for them.".into()))),
            )
            .child(
                v_flex().gap_2().child(heading("Download folder")).child(
                    card(cx).child(
                        h_flex()
                            .gap_3()
                            .child(
                                Icon::new(IconName::Folder)
                                    .text_color(cx.theme().accent_foreground),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .child(clipped("folder", self.state.download_dir.clone())),
                            )
                            .child(
                                Button::new("change-folder")
                                    .cursor_pointer()
                                    .small()
                                    .label("Change")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.browser = Some(Browser::new(Purpose::DownloadFolder));
                                        cx.notify();
                                    })),
                            ),
                    ),
                ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(heading("Transfer history"))
                            .child(
                                Switch::new("history")
                                    .cursor_pointer()
                                    .accessibility_label("Remember the last 100 transfers")
                                    .color(cx.theme().accent_foreground)
                                    .checked(self.state.history_enabled)
                                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                                        this.act(Action::SetHistory(*on), cx);
                                    })),
                            ),
                    )
                    .child(note(
                        "Save names, sizes and results for the last 100 transfers.".into(),
                    ))
                    .child(
                        h_flex().child(
                            Button::new("clear-history")
                                .cursor_pointer()
                                .small()
                                .label("Clear history")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.act(Action::ClearHistory, cx);
                                })),
                        ),
                    ),
            )
            .child(note(format!(
                "PolyDrop {} · GPL-3.0\nQuick Share by asulwer/rquickshare · AirDrop by Owly",
                env!("CARGO_PKG_VERSION")
            )))
    }

    /// The bar below the main page.
    pub fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .px_5()
            .py_3()
            .gap_2()
            .bg(cx.theme().group_box)
            .text_sm()
            .child(Icon::new(IconName::Monitor).text_color(cx.theme().muted_foreground))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(clipped("computer-name", self.state.device_name.clone())),
            )
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("settings")
                    .cursor_pointer()
                    .ghost()
                    .icon(IconName::Settings)
                    .label("Settings")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let name = this.state.device_name.clone();
                        this.settings = Some(Settings::new(&name, window, cx));
                        cx.notify();
                    })),
            )
    }
}
