//! PolyDrop's palette follows the desktop appearance. The visibility panel
//! stays dark in both modes so the same Aqua Splash button works on either.
use std::borrow::Cow;

use gpui::{App, Hsla, Window, px, rgb};
use gpui_component::Theme;

pub const AQUA: u32 = 0x85ced1;
pub const PANEL: u32 = 0x103a3e;
pub const PANEL_TEXT: u32 = 0xf5fbfa;
pub const PANEL_DETAIL: u32 = 0xc2dedc;

// Static instances of https://github.com/google/fonts/tree/main/ofl/googlesans
// (opsz 18, GRAD 0). GPUI on Linux matches weights by installed face.
pub fn load_fonts(cx: &App) {
    cx.text_system()
        .add_fonts(vec![
            Cow::Borrowed(include_bytes!("../fonts/GoogleSans-Regular.ttf")),
            Cow::Borrowed(include_bytes!("../fonts/GoogleSans-SemiBold.ttf")),
        ])
        .expect("embedded Google Sans fonts");
}

pub fn sync(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
    Theme::update(cx, apply);
}

fn apply(theme: &mut Theme) {
    let dark = theme.is_dark();
    let pair = |light, night| -> Hsla { rgb(if dark { night } else { light }).into() };
    theme.font_family = "Google Sans".into();
    theme.radius = px(9.);
    theme.radius_lg = px(16.);

    theme.background = pair(0xf7f7f2, 0x10191b);
    theme.foreground = pair(0x172e31, 0xeaf4f3);
    theme.group_box = pair(0xffffff, 0x1b282b);
    theme.muted_foreground = pair(0x52676a, 0xacc0c2);
    theme.border = pair(0xdce3df, 0x314347);
    theme.title_bar = theme.background;
    theme.title_bar_border = theme.background;
    theme.popover = theme.group_box;
    theme.popover_foreground = theme.foreground;

    theme.primary = rgb(AQUA).into();
    theme.primary_foreground = rgb(0x092f33).into();
    theme.primary_hover = rgb(0x9cdddf).into();
    theme.primary_active = rgb(0x69bcbf).into();
    theme.button_primary = theme.primary;
    theme.button_primary_foreground = theme.primary_foreground;
    theme.button_primary_hover = theme.primary_hover;
    theme.button_primary_active = theme.primary_active;

    theme.accent = pair(0xddf2f1, 0x214145);
    theme.accent_foreground = pair(0x106366, AQUA);
    theme.secondary_foreground = theme.foreground;
    theme.button = theme.group_box;
    theme.button_foreground = theme.foreground;
    theme.button_hover = theme.accent;
    theme.button_active = pair(0xc7e9e8, 0x285459);
    theme.list_hover = pair(0xebefeb, 0x243336);
    theme.list_active = theme.accent;
    theme.drop_target = theme.accent;
    theme.selection = theme.primary.opacity(0.4);
    theme.input = pair(0x839595, 0x71888b);
    theme.ring = theme.accent_foreground;
    theme.caret = theme.accent_foreground;
    theme.switch = theme.input;
    theme.switch_thumb = pair(0xffffff, 0x092f33);
    theme.progress_bar = pair(0x16777a, AQUA);
    theme.danger = pair(0xb4412f, 0xffab98);
}
