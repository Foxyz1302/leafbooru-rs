//! Cache size walk, two-click clear, and their background threads.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, Theme};

use super::{section_heading, SettingsView};

const CACHE_POLL_INTERVAL: Duration = Duration::from_millis(120);
/// Stop walking a pathological cache tree; the number shown is then partial.
const CACHE_SCAN_CAP: usize = 200_000;

/// Result of one background cache job.
pub(super) enum CacheMsg {
    Size(u64, bool),
    Cleared(Result<(), String>),
}

impl SettingsView {
    pub(super) fn start_cache_scan(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.cache_size = None;
        self.cache_status = None;
        self.clearing = false;
        let root = self.model.cache_root.clone();
        let (tx, rx) = mpsc::channel();
        self.cache_rx = Some(rx);
        std::thread::spawn(move || {
            let (bytes, capped) = cache_size(&root);
            let _ = tx.send(CacheMsg::Size(bytes, capped));
        });
        self.spawn_cache_poll(window, cx);
    }

    fn spawn_cache_poll(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Dropping the previous task cancels any poll still in flight.
        self.cache_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(CACHE_POLL_INTERVAL).await;
                let done = this
                    .update_in(cx, |this, _, cx| this.poll_cache(cx))
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        }));
    }

    fn poll_cache(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(rx) = self.cache_rx.take() else {
            return true;
        };
        match rx.try_recv() {
            Ok(CacheMsg::Size(bytes, capped)) => {
                self.cache_size = Some((bytes, capped));
                cx.notify();
                true
            }
            Ok(CacheMsg::Cleared(result)) => {
                self.clearing = false;
                match result {
                    Ok(()) => {
                        self.cache_size = Some((0, false));
                        self.cache_status = None;
                    }
                    Err(err) => {
                        self.cache_status = Some(format!("Clear failed: {err}"));
                    }
                }
                cx.notify();
                true
            }
            Err(TryRecvError::Empty) => {
                self.cache_rx = Some(rx);
                false
            }
            Err(TryRecvError::Disconnected) => {
                self.clearing = false;
                self.cache_status = Some("Cache worker stopped".to_owned());
                cx.notify();
                true
            }
        }
    }

    fn on_clear_cache(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.clearing {
            return;
        }
        if !self.clear_armed {
            // First click arms; second click clears.
            self.clear_armed = true;
            cx.notify();
            return;
        }
        self.clear_armed = false;
        self.clearing = true;
        self.cache_status = None;
        self.cache_size = None;

        let root = self.model.cache_root.clone();
        let (tx, rx) = mpsc::channel();
        self.cache_rx = Some(rx);
        std::thread::spawn(move || {
            let result = clear_cache_dir(&root).map_err(|err| err.to_string());
            let _ = tx.send(CacheMsg::Cleared(result));
        });
        self.spawn_cache_poll(window, cx);
        cx.notify();
    }

    pub(super) fn cache_section(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let size_text = if self.clearing {
            "Clearing…".to_owned()
        } else if let Some((bytes, capped)) = self.cache_size {
            if capped {
                format!("{} (partial)", human_size(bytes))
            } else {
                human_size(bytes)
            }
        } else {
            "Calculating…".to_owned()
        };

        let armed = self.clear_armed;
        let clear_label = if self.clearing {
            "Clearing…"
        } else if armed {
            "Confirm clear"
        } else {
            "Clear cache"
        };
        let clear_button = {
            let button = Button::new("cache-clear")
                .label(clear_label)
                .min_h(px(40.))
                .disabled(self.clearing);
            let button = if armed {
                button.danger()
            } else {
                button.secondary()
            };
            button.on_click(cx.listener(|this, _, window, cx| this.on_clear_cache(window, cx)))
        };

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading("CACHE", theme.muted_foreground))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.model.cache_root.display().to_string()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(format!("Size: {size_text}")),
                    )
                    .child(clear_button),
            )
            .when_some(self.cache_status.clone(), |section, message| {
                section.child(div().text_xs().text_color(theme.danger).child(message))
            })
    }
}

/// Total size of regular files under `root`, never following symlinks and
/// never leaving `root`. Capped so a pathological tree cannot hang the worker.
fn cache_size(root: &Path) -> (u64, bool) {
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > CACHE_SCAN_CAP {
                return (total, true);
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if file_type.is_file() {
                if let Ok(metadata) = entry.metadata() {
                    total = total.saturating_add(metadata.len());
                }
            }
        }
    }
    (total, false)
}

/// Remove everything inside `root`, keeping the directory itself. Symlinks are
/// removed, never traversed.
fn clear_cache_dir(root: &Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
