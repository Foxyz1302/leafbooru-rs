//! The detail facts sheet: post facts plus clickable tag pills grouped by
//! category. Tag clicks emit [`DetailEvent::Search`] so the root can start a
//! new search.

use gpui::*;
use gpui_kit::component::StyledExt;
use leafbooru_core::models::{Post, TagKind};

use crate::detail_view::DetailEvent;

use super::DetailView;

impl DetailView {
    pub(super) fn sheet_height(&self) -> f32 {
        (self.height * 0.45).clamp(260.0, 520.0).min(self.height)
    }

    /// Bottom panel (~45 % of the viewport, at most 520 px).
    pub(super) fn facts_sheet(&self, post: &Post, cx: &Context<Self>) -> AnyElement {
        let mut facts: Vec<AnyElement> = Vec::new();
        facts.push(fact_chip(format!("{} × {}", post.width, post.height)));
        facts.push(fact_chip(if post.is_video() {
            "video".to_owned()
        } else {
            "image".to_owned()
        }));
        if let Some(rating) = post.rating.as_deref().filter(|value| !value.is_empty()) {
            facts.push(fact_chip(format!("rating {}", rating_label(rating))));
        }
        facts.push(fact_chip(format!("score {}", post.score)));
        if let Some(size) = post.file_size {
            facts.push(fact_chip(human_file_size(size)));
        }
        if let Some(duration) = post.duration_ms {
            facts.push(fact_chip(format_duration(duration)));
        }
        if let Some(uploader) = post.uploader.as_deref().filter(|value| !value.is_empty()) {
            facts.push(fact_chip(format!("by {uploader}")));
        }
        if let Some(created) = post.created_at.as_deref() {
            let date: String = created.chars().take(10).collect();
            if !date.is_empty() {
                facts.push(fact_chip(date));
            }
        }
        if let Some(extension) = post.extension.as_deref().filter(|value| !value.is_empty()) {
            facts.push(fact_chip(extension.to_owned()));
        }
        if let Some(url) = post.source_url.as_deref().filter(|value| !value.is_empty()) {
            facts.push(fact_chip(format!("source: {url}")));
        }

        let mut groups: Vec<AnyElement> = Vec::new();
        for kind in TagKind::group_order() {
            let tags: Vec<_> = post.tags.iter().filter(|tag| tag.kind == kind).collect();
            if tags.is_empty() {
                continue;
            }
            let mut pills: Vec<AnyElement> = Vec::new();
            for tag in tags {
                let name = tag.name.clone();
                let (background, foreground) = tag_colors(kind);
                pills.push(
                    div()
                        .id(format!("detail-tag-{name}"))
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .bg(background)
                        .text_color(foreground)
                        .text_sm()
                        .cursor_pointer()
                        .hover(|style| style.opacity(0.85))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            // The root drops this view on Search; release the
                            // player's dynamic texture while a window exists.
                            this.stop_video(window);
                            cx.emit(DetailEvent::Search(name.clone()));
                        }))
                        .child(tag.name.clone())
                        .into_any_element(),
                );
            }
            groups.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(tag_colors(kind).1)
                            .child(tag_group_label(kind)),
                    )
                    .child(div().flex().flex_wrap().gap_1().children(pills))
                    .into_any_element(),
            );
        }
        if groups.is_empty() {
            groups.push(
                div()
                    .text_sm()
                    .text_color(rgb(0x8a8a94))
                    .child("no tags")
                    .into_any_element(),
            );
        }

        let height = self.sheet_height();
        div()
            .id("detail-sheet")
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(height))
            .occlude()
            .flex()
            .flex_col()
            .bg(rgb(0x121216))
            .border_t_1()
            .border_color(rgb(0x2c2c34))
            .text_color(rgb(0xe4e4ea))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_2()
                    .child(div().text_lg().font_bold().child("Details"))
                    .child(
                        div()
                            .id("detail-sheet-close")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(0x26262e))
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(0x34343e)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sheet_open = false;
                                cx.notify();
                            }))
                            .child("Close"),
                    ),
            )
            .child(
                div()
                    .id("detail-sheet-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px_4()
                    .pb_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(div().flex().flex_wrap().gap_1().children(facts))
                    .children(groups),
            )
            .into_any_element()
    }
}

fn fact_chip(text: String) -> AnyElement {
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(0x212129))
        .text_color(rgb(0xd4d4dc))
        .text_sm()
        .child(text)
        .into_any_element()
}

fn tag_group_label(kind: TagKind) -> &'static str {
    match kind {
        TagKind::Artist => "Artist",
        TagKind::Copyright => "Copyright",
        TagKind::Character => "Character",
        TagKind::General => "General",
        TagKind::Meta => "Meta",
    }
}

/// Pill background/text: Artist red, Copyright purple, Character green,
/// General blue, Meta amber.
fn tag_colors(kind: TagKind) -> (Rgba, Rgba) {
    match kind {
        TagKind::Artist => (rgba(0xef444433), rgb(0xfca5a5)),
        TagKind::Copyright => (rgba(0xa855f733), rgb(0xd8b4fe)),
        TagKind::Character => (rgba(0x22c55e33), rgb(0x86efac)),
        TagKind::General => (rgba(0x3b82f633), rgb(0x93c5fd)),
        TagKind::Meta => (rgba(0xf59e0b33), rgb(0xfcd34d)),
    }
}

fn rating_label(rating: &str) -> String {
    match rating.to_ascii_lowercase().as_str() {
        "s" => "safe".to_owned(),
        "q" => "questionable".to_owned(),
        "e" => "explicit".to_owned(),
        other => other.to_owned(),
    }
}

fn human_file_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}

fn format_duration(ms: u64) -> String {
    let total = ms / 1000;
    format!("{:02}:{:02}", total / 60, total % 60)
}
