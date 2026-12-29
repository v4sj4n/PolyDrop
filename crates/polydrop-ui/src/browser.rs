//! Choosing files to send, or a folder to save to.
//!
//! The system's file picker comes from a desktop portal, which a plain window
//! manager may not have. This one looks and works the same everywhere.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit_assets::IconName;
use polydrop_dbus::Device;

use crate::window::{Window, clipped};
use polydrop_client::Action;

#[derive(Debug, PartialEq)]
struct Entry {
    name: String,
    path: PathBuf,
    is_folder: bool,
}

#[derive(Clone)]
pub enum Purpose {
    SendTo(Device),
    DownloadFolder,
}

pub struct Browser {
    purpose: Purpose,
    folder: PathBuf,
    entries: Vec<Entry>,
    chosen: BTreeSet<PathBuf>,
    problem: Option<String>,
}

impl Browser {
    pub fn new(purpose: Purpose) -> Self {
        let home = directories::UserDirs::new()
            .map_or_else(|| PathBuf::from("/"), |d| d.home_dir().to_owned());
        let mut browser = Self {
            purpose,
            folder: PathBuf::new(),
            entries: Vec::new(),
            chosen: BTreeSet::new(),
            problem: None,
        };
        browser.open(home);
        browser
    }

    fn open(&mut self, folder: PathBuf) {
        self.chosen.clear();
        let folders_only = matches!(self.purpose, Purpose::DownloadFolder);
        (self.entries, self.problem) = match list(&folder) {
            Ok(mut entries) => {
                entries.retain(|e| e.is_folder || !folders_only);
                (entries, None)
            }
            Err(e) => (
                Vec::new(),
                Some(format!("This folder cannot be opened: {e}.")),
            ),
        };
        self.folder = folder;
    }

    fn click(&mut self, index: usize) {
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        let path = entry.path.clone();
        if entry.is_folder {
            self.open(path);
        } else if !self.chosen.remove(&path) {
            self.chosen.insert(path);
        }
    }
}

/// Folders first, then files, both by name. Hidden entries are left out.
fn list(folder: &Path) -> std::io::Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = std::fs::read_dir(folder)?
        .filter_map(Result::ok)
        .map(|e| Entry {
            name: e.file_name().to_string_lossy().into_owned(),
            // Follows links, unlike the type in the entry itself.
            is_folder: e.path().is_dir(),
            path: e.path(),
        })
        .filter(|e| !e.name.starts_with('.'))
        .collect();
    entries.sort_by_cached_key(|e| (Reverse(e.is_folder), e.name.to_lowercase()));
    Ok(entries)
}

impl Window {
    pub fn render_browser(&self, browser: &Browser, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let parent = browser.folder.parent().map(Path::to_owned);
        let count = browser.chosen.len();
        let (confirm, ready) = match (&browser.purpose, count) {
            (Purpose::DownloadFolder, _) => ("Save files here".into(), browser.problem.is_none()),
            (Purpose::SendTo(_), 0) => ("Send files".into(), false),
            (Purpose::SendTo(_), 1) => ("Send 1 file".into(), true),
            (Purpose::SendTo(_), n) => (format!("Send {n} files"), true),
        };

        let title = match &browser.purpose {
            Purpose::SendTo(device) => format!("Send to {}", device.name),
            Purpose::DownloadFolder => "Choose download folder".into(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .px_4()
                    .pt_3()
                    .text_xl()
                    .font_semibold()
                    .child(clipped("picker-title", title)),
            )
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Button::new("up")
                            .small()
                            .icon(IconName::ArrowUp)
                            .label("Up")
                            .disabled(parent.is_none())
                            .when(parent.is_some(), |button| button.cursor_pointer())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let (Some(b), Some(p)) = (&mut this.browser, &parent) {
                                    b.open(p.clone());
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(muted)
                            .child(clipped(
                                "current-folder",
                                browser.folder.display().to_string(),
                            )),
                    ),
            )
            .when_some(browser.problem.clone(), |this, problem| {
                this.child(
                    div()
                        .p_3()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(problem),
                )
            })
            .when(
                browser.entries.is_empty() && browser.problem.is_none(),
                |this| {
                    this.child(
                        div()
                            .p_3()
                            .text_sm()
                            .text_color(muted)
                            .child("There is nothing to choose here."),
                    )
                },
            )
            .child(
                uniform_list(
                    SharedString::from(browser.folder.display().to_string()),
                    browser.entries.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|index| this.render_entry(index, cx))
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .justify_end()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        Button::new("close-browser")
                            .cursor_pointer()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.browser = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("confirm-browser")
                            .primary()
                            .label(confirm)
                            .disabled(!ready)
                            .when(ready, |button| button.cursor_pointer())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(b) = this.browser.take() {
                                    let action = match b.purpose {
                                        Purpose::SendTo(device) => {
                                            Action::Send(device.id, b.chosen.into_iter().collect())
                                        }
                                        Purpose::DownloadFolder => Action::SetDownloadDir(b.folder),
                                    };
                                    this.act(action, cx);
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_entry(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let browser = self.browser.as_ref()?;
        let entry = browser.entries.get(index)?;
        let theme = cx.theme();
        let chosen = browser.chosen.contains(&entry.path);
        let row = h_flex()
            .id(index)
            .h(px(40.))
            .px_3()
            .gap_2()
            .w_full()
            .cursor_pointer()
            .text_sm()
            .when(!chosen, |row| row.hover(|s| s.bg(theme.list_hover)))
            .when(chosen, |s| s.bg(theme.list_active))
            .child(
                Icon::new(if entry.is_folder {
                    IconName::Folder
                } else {
                    IconName::File
                })
                .text_color(if entry.is_folder || chosen {
                    theme.accent_foreground
                } else {
                    theme.muted_foreground
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(clipped("entry-name", entry.name.clone())),
            )
            .when(entry.is_folder, |row| {
                row.child(Icon::new(IconName::ChevronRight).text_color(theme.muted_foreground))
            })
            .when(chosen, |row| {
                row.child(Icon::new(IconName::Check).text_color(theme.accent_foreground))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(b) = &mut this.browser {
                    b.click(index);
                    cx.notify();
                }
            }));
        Some(row.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_come_first_and_hidden_files_are_left_out() {
        let dir = std::env::temp_dir().join(format!("polydrop-browser-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("zoo")).unwrap();
        for name in ["b.txt", "A.txt", ".hidden"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let names: Vec<_> = list(&dir).unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["zoo", "A.txt", "b.txt"]);
    }
}
