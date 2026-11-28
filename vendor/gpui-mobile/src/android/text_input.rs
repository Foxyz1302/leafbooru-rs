//! UI-thread IME events are queued, then applied on GPUI's native thread.

use crate::KeyboardType;
use gpui::{
    DispatchEventResult, KeyDownEvent, Keystroke, Modifiers, PlatformInput, PlatformInputHandler,
};
use parking_lot::Mutex;
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

static SESSION: AtomicU64 = AtomicU64::new(0);
static COMPOSING: AtomicBool = AtomicBool::new(false);
static EVENTS: Mutex<VecDeque<ImeEvent>> = Mutex::new(VecDeque::new());

/// A keyboard-show request waiting for the next [`drain`].
///
/// `text_input_state_changed(FocusGained)` runs inside GPUI's draw, where the
/// window has been taken out of the app: `PlatformInputHandler::text_for_range`
/// goes through `AsyncWindowContext::update`, which finds no window and silently
/// returns `None` there. The show is therefore deferred until the next frame
/// callback (`drain` runs on the platform thread *before* GPUI updates the
/// window), so the focused field's text can be read and handed to the Java
/// EditText proxy. Without that text the IME composes against an empty buffer
/// and has no document to run its suggestions against.
static PENDING_SHOW: Mutex<Option<KeyboardType>> = Mutex::new(None);

/// Ask for the software keyboard; the show happens on the next [`drain`].
pub(super) fn request_show_keyboard(keyboard_type: KeyboardType) {
    *PENDING_SHOW.lock() = Some(keyboard_type);
    // Keyboard requests do not go through GPUI's invalidator; wake the frame
    // source so a `drain` (and therefore the show) actually happens.
    crate::mark_text_input_dirty();
}

/// Drop a pending show (focus was lost before the frame callback ran).
pub(super) fn cancel_pending_show() {
    *PENDING_SHOW.lock() = None;
}

/// Show the keyboard and seed the Java proxy with the field's current text.
fn show_pending_keyboard(slot: &Rc<RefCell<Option<PlatformInputHandler>>>) {
    let Some(keyboard_type) = PENDING_SHOW.lock().take() else {
        return;
    };
    let mut text = String::new();
    let handler = slot.borrow_mut().take();
    if let Some(mut handler) = handler {
        let mut adjusted = None;
        if let Some(current) = handler.text_for_range(0..usize::MAX, &mut adjusted) {
            text = current;
        }
        // No RefCell borrow spans the GPUI update above (which may replace the
        // handler); put it back only when nothing newer was installed.
        let mut current = slot.borrow_mut();
        if current.is_none() {
            *current = Some(handler);
        }
    }
    // A masked `InputState` reports its document as repeated U+2022 (its
    // private `MASK_CHAR`), never the real text. Seeding that would let the
    // next commit write literal bullets into the field, so treat an all-mask
    // buffer as unknown and seed empty — the pre-mirror behaviour for masked
    // fields, which need a masked-aware handler API to support properly.
    if !text.is_empty() && text.chars().all(|c| c == '\u{2022}') {
        text.clear();
    }
    super::jni::show_keyboard_now(keyboard_type, &text);
}

pub(super) struct ImeEvent {
    pub session: u64,
    pub kind: i32,
    pub text: String,
    pub start: usize,
    pub end: usize,
}

pub(super) fn new_session() -> u64 {
    let session = SESSION.fetch_add(1, Ordering::AcqRel) + 1;
    EVENTS.lock().clear();
    COMPOSING.store(false, Ordering::Release);
    session
}

pub(super) fn enqueue(event: ImeEvent) {
    if event.session == SESSION.load(Ordering::Acquire) {
        EVENTS.lock().push_back(event);
        crate::mark_text_input_dirty();
    }
}

pub(super) fn drain(
    slot: &Rc<RefCell<Option<PlatformInputHandler>>>,
    input: &mut dyn FnMut(PlatformInput) -> DispatchEventResult,
) {
    // Outside GPUI's window update here, which is what makes reading the
    // focused field's text possible; must run before the queued events so a
    // first keystroke composes against the seeded document.
    show_pending_keyboard(slot);
    let events = std::mem::take(&mut *EVENTS.lock());
    for event in events {
        if event.session != SESSION.load(Ordering::Acquire) {
            continue;
        }
        if event.kind == 5 {
            // The user hid the keyboard (back) but the input keeps focus: unlike 4 this
            // is not an Escape, which would close whatever owns the field (a search
            // overlay, with its query). See `jni::keyboard_hidden_by_user`.
            finish_composition(slot);
            super::jni::keyboard_hidden_by_user();
            continue;
        }
        if event.kind == 4 {
            finish_composition(slot);
            input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke {
                    key: "escape".into(),
                    key_char: None,
                    modifiers: Modifiers::default(),
                },
                is_held: false,
                prefer_character_input: false,
            }));
            continue;
        }
        // No RefCell borrow spans a GPUI update (which may replace the handler).
        let Some(mut handler) = slot.borrow_mut().take() else {
            forward_legacy_text(event.kind, &event.text, event.start, |text| {
                crate::dispatch_text_input(text);
            });
            continue;
        };
        match event.kind {
            0 => {
                COMPOSING.store(true, Ordering::Release);
                // The Java proxy mirrors the whole field, so `event.text` is the
                // document, not a fragment: replace all of it. `None` (replace the
                // selection) inserted at the caret and duplicated the text.
                let whole = document_range(&mut handler);
                handler.replace_and_mark_text_in_range(
                    Some(whole),
                    &event.text,
                    Some(event.start..event.end),
                );
            }
            1 => {
                COMPOSING.store(false, Ordering::Release);
                let whole = document_range(&mut handler);
                handler.replace_text_in_range(Some(whole), &event.text);
                handler.unmark_text();
            }
            2 | 3 => {
                if let Some(selection) = handler.selected_text_range(false) {
                    let mut adjusted = None;
                    if let Some(text) = handler.text_for_range(0..usize::MAX, &mut adjusted) {
                        let range = deletion_range(
                            &text,
                            selection.range,
                            event.start,
                            event.end,
                            event.kind == 3,
                        );
                        handler.replace_text_in_range(Some(range), "");
                    }
                }
            }
            _ => {}
        }
        let mut current = slot.borrow_mut();
        if current.is_none() {
            *current = Some(handler);
        }
    }
}

/// UTF-16 range covering the focused field's whole document.
///
/// The Android proxy mirrors the entire field, so a commit carries the whole
/// buffer and must replace the document rather than the selection.
fn document_range(handler: &mut PlatformInputHandler) -> std::ops::Range<usize> {
    let mut adjusted = None;
    match handler.text_for_range(0..usize::MAX, &mut adjusted) {
        Some(text) => 0..text.chars().map(char::len_utf16).sum(),
        None => 0..0,
    }
}

pub(super) fn finish_composition(slot: &Rc<RefCell<Option<PlatformInputHandler>>>) {
    if !COMPOSING.swap(false, Ordering::AcqRel) {
        return;
    }
    let handler = slot.borrow_mut().take();
    if let Some(mut handler) = handler {
        handler.unmark_text();
        let mut current = slot.borrow_mut();
        if current.is_none() {
            *current = Some(handler);
        }
    }
    super::jni::reset_keyboard_composition();
}

/// Keep the original TextInput callback contract for clients without a platform
/// input handler. Its backspace sentinel deletes one character per callback;
/// exact UTF-16 ranges and forward deletion require PlatformInputHandler.
fn forward_legacy_text(kind: i32, text: &str, before: usize, mut dispatch: impl FnMut(&str)) {
    match kind {
        1 => dispatch(text),
        2 | 3 => {
            for _ in 0..before {
                dispatch("\x08");
            }
        }
        _ => {}
    }
}

/// Android offers deletion in either UTF-16 units or Unicode code points.
/// Round UTF-16 endpoints outwards so a surrogate pair is never split.
fn deletion_range(
    text: &str,
    selection: std::ops::Range<usize>,
    before: usize,
    after: usize,
    code_points: bool,
) -> std::ops::Range<usize> {
    let mut boundaries = vec![0];
    for ch in text.chars() {
        boundaries.push(boundaries.last().unwrap() + ch.len_utf16());
    }
    let length = *boundaries.last().unwrap();
    if code_points {
        let start_index = boundaries.partition_point(|offset| *offset < selection.start);
        let end_index = boundaries.partition_point(|offset| *offset < selection.end);
        boundaries[start_index.saturating_sub(before)]
            ..boundaries[end_index.saturating_add(after).min(boundaries.len() - 1)]
    } else {
        let start = selection.start.saturating_sub(before);
        let end = selection.end.saturating_add(after).min(length);
        let start_index = boundaries
            .partition_point(|offset| *offset <= start)
            .saturating_sub(1);
        let end_index = boundaries.partition_point(|offset| *offset < end);
        boundaries[start_index]..boundaries[end_index]
    }
}

#[cfg(test)]
mod tests {
    use super::{deletion_range, forward_legacy_text};
    #[test]
    fn legacy_inputs_receive_commits_and_backspace_sentinels() {
        let mut received = Vec::new();
        for (kind, text, before) in [(0, "ni", 0), (1, "你", 0), (2, "", 1), (3, "", 2)] {
            forward_legacy_text(kind, text, before, |text| received.push(text.to_owned()));
        }
        assert_eq!(received, vec!["你", "\x08", "\x08", "\x08"]);
    }

    #[test]
    fn deletion_preserves_surrogate_pairs() {
        assert_eq!(deletion_range("你😀好", 3..3, 1, 0, false), 1..3);
        assert_eq!(deletion_range("你😀好", 1..1, 0, 1, false), 1..3);
        assert_eq!(deletion_range("你😀好", 3..3, 2, 0, true), 0..3);
        assert_eq!(deletion_range("你😀好", 1..1, 0, 2, true), 1..4);
        assert_eq!(deletion_range("你😀好", 0..0, 99, 99, true), 0..4);
    }
}
