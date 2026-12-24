//! The settings page. The service stores every setting.

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Subscription,
    div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Sizable, StyledExt, h_flex, v_flex};

use crate::browser::{Browser, Purpose};
use crate::client::Action;
use crate::window::{Window, card, heading};

/// Open while the settings page is shown.
pub struct Settings {
    name: Entity<InputState>,
    _enter: Subscription,
}

impl Settings {
    pub fn new(name: &str, window: &mut gpui::Window, cx: &mut Context<Window>) -> Self {
        let name = SharedString::from(name.to_owned());
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let _enter = cx.subscribe(&name, |this: &mut Window, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_name(cx);
            }
        });
        Self { name, _enter }
    }
}

impl Window {
    fn save_name(&mut self, cx: &mut Context<Self>) {
        if let Some(settings) = &self.settings {
            let name = settings.name.read(cx).value().to_string();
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
                    .child(div().text_lg().font_semibold().child("Settings"))
                    .child(
                        Button::new("close-settings")
                            .small()
                            .label("Done")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(heading("Name shown to other devices"))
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
                                    .label("Save")
                                    .on_click(cx.listener(|this, _, _, cx| this.save_name(cx))),
                            ),
                    )
                    .child(note(format!(
                        "Now \"{}\". Leave it empty to use this computer's own name.",
                        self.state.device_name
                    ))),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(heading("Received files are saved in"))
                    .child(
                        card(cx).child(
                            h_flex()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(self.state.download_dir.clone()),
                                )
                                .child(Button::new("change-folder").small().label("Change").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.browser = Some(Browser::new(Purpose::DownloadFolder));
                                        cx.notify();
                                    }),
                                )),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(heading("History"))
                    .child(
                        Switch::new("history")
                            .label("Remember the last 100 transfers")
                            .checked(self.state.history_enabled)
                            .on_change(cx.listener(|this, on: &bool, _, cx| {
                                this.act(Action::SetHistory(*on), cx);
                            })),
                    )
                    .child(note(
                        "Names, sizes and results only, never the files themselves.".into(),
                    ))
                    .child(
                        h_flex().child(
                            Button::new("clear-history")
                                .small()
                                .label("Clear history")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.act(Action::ClearHistory, cx);
                                })),
                        ),
                    ),
            )
            .child(note(format!(
                "PolyDrop {}. Free software under GPL-3.0. Quick Share engine: asulwer/rquickshare.",
                env!("CARGO_PKG_VERSION")
            )))
    }

    /// The bar below the main page.
    pub fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .px_4()
            .py_2()
            .justify_end()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("settings")
                    .small()
                    .ghost()
                    .label("Settings")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let name = this.state.device_name.clone();
                        this.settings = Some(Settings::new(&name, window, cx));
                        cx.notify();
                    })),
            )
    }
}
