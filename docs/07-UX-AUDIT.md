# 07 — GPUI shell UX/UI audit vs Flutter leafbooru

Read-only audit, 2026-11-26. Reference aliases: `RS` = this repo, `FL` = `/mnt/torrents/G_drive_backup/.Projects/SoyDev/Flutter/leafbooru`, `CE` = `gpui_ce_elements-0.3.0`, `GP` = `gpui-ce-0.3.0`.

**Status after audit:** G1 (sync thumbnail fetch in render), G4 (sync/duplicating paging) and G5 (insertion-order LRU) were fixed in the same session (background thumbnail worker, keyset cursor + dedupe, access-order LRU). Line numbers below refer to the pre-fix tree.

## 0. Decisive constraint: gpui_ce_elements 0.3.0 has only two modules

`CE/src/lib.rs:6-7` exports exactly `editable_text` and `switch`. The complete public surface is: `text_input` / `text_area` / `editable_text` (`CE/src/editable_text/element.rs:26,75,84`), `EditableTextState` (`CE/src/editable_text/state.rs:51`), `Caret` / `TextChanged` / `StringStorage`, the action set (`CE/src/editable_text/actions.rs:25,153`), and `BaseSwitch` / `BaseSwitchThumb` (`CE/src/switch.rs:23,136`).

There is **no** button, slider, scroll container, popover, dialog, tooltip, checkbox, tab, or menu component in 0.3.0. The only tooltip primitive is gpui-ce core `div().tooltip` (`GP/src/elements/div.rs:880`), not the elements crate. The only virtualization primitives are gpui-ce core `list` (`GP/src/elements/list.rs:75`) and `uniform_list` (`GP/src/elements/uniform_list.rs:72`).

Consequence: the only real replacement opportunities in the current shell are the search/user inputs (already `text_input`, `RS/gpui/src/main.rs:942-958,1040-1056`) and future settings switches (`BaseSwitch`). Everything else stays hand-rolled. High-impact work is UX parity, not component substitution.

## 1. UX gaps by flow (ranked)

### 1.1 Grid scroll and virtualization — P0

**G1. Media fetches happened synchronously inside the render pass.** Flutter fetches/decodes thumbnails asynchronously with a 150 ms fade (`FL/lib/search_view.dart:954-1015`). Rust called `state.thumbnail_path` per newly visible post and again per tile in `grid_view`, which can block on HTTP (`RS/core/src/state.rs:153-180`). **Fixed:** background worker + path map; render only reads the map.

**G2. Per-frame O(n) layout work.** Every frame rebuilds the aspect vector and scans every tile twice (`RS/gpui/src/main.rs:861-897`). Fine at 20–200 posts; degrades at 10k. Fix: cache layout keyed by `(post generation, width)` and select the visible band per column (binary search) instead of scanning.

**G3. Thumbnails decode at full resolution.** Flutter decodes at tile width (`FL/lib/search_view.dart:966-972`); Rust passes the full file to `img(path)`. GPUI exposes no decode-size hint, so this needs a manual decode/resize path. Memory/decode jank on large thumbnails.

**G4. Paging was synchronous, unguarded, non-deduplicating.** Flutter has async `_loadMore` with generation guard, dedupe, error preservation and 5-post prefetch (`FL/lib/search_view.dart:99-129,880-905`). **Fixed:** async `request_more`/`poll_more`, `Page.next_cursor`, `apply_more` dedupe, stop when a page adds nothing. Still missing: a visible footer (spinner/Retry/End).

**G5. The “LRU” was insertion-ordered.** **Fixed:** revisiting an id moves it to the back.

### 1.2 Detail view — P0

**G6. Detail replaces the grid instead of being a viewer over it.** Flutter pushes a transparent route over the mounted grid with hero flight (`FL/lib/search_view.dart:787-813`), a pager, swipe, tap-to-toggle chrome, double-tap/pinch zoom (`FL/lib/post_view.dart:1022-1058`). Rust swaps the body (`RS/gpui/src/main.rs:1129-1133,1388-1710`) with Back/Prev/Next buttons. Fix staged: overlay detail, keep grid mounted, keyboard/swipe prev-next, thumbnail strip; then hero transition.

**G7. Detail metadata/actions are thin.** Flutter shows dimensions, type, size, duration, score, favorites, rating, date, uploader, id, source, quick searches, related parent/children, actions and keyboard tag actions (`FL/lib/post_sheet.dart:28-40,144-241,245-491`). Rust shows dimensions, score and kind; tags are inert (`RS/gpui/src/main.rs:1596-1608,1697-1707`). Blocker: `Post` lacks size/duration/rating/uploader/date/source/extension/parent/children (`RS/core/src/models.rs:52-68` vs `FL/lib/booru/models.dart:11-48`) and `BooruSource` has no `get_post`. Step 1: tag click seeds the query, plus copy/add/exclude actions.

**G8. Detail content cannot scroll.** Flutter details are a snapping scrollable sheet (`FL/lib/post_details_layer.dart:119-126,278-390`). Rust root detail has no overflow (`RS/gpui/src/main.rs:1613-1620`); tags clip on short windows.

**G9. Grid position does not follow the viewer.** Flutter keeps the tapped tile aligned when returning (`FL/lib/search_view.dart:815-836`). Rust returns to the old offset.

### 1.3 Loading, error and empty states — P0/P1

**G10. Search has no body loading state and keeps stale results.** Rust sets `searching = true` but keeps old posts; “Searching…” shows only when empty (`RS/gpui/src/main.rs:541-576,1252-1260`). Fix: explicit idle/loading/loaded/empty/error state, disable Search while running.

**G11. Errors are status-bar text only, detected by substring matching** `"failed" | "unavailable" | "rejected" | "error"` (`RS/gpui/src/main.rs:987-990`); empty path ignores errors. Fix: typed error field + body error panel with Retry.

**G12. No load-more footer / end-of-results / retry.** Flutter has spinner, Retry and “End of results · N posts” (`FL/lib/search_view.dart:1343-1393`).

**G13. Image failures have no retry; video shows only a text placeholder.** Flutter has “Tap to retry” and buffering spinner (`FL/lib/search_view.dart:1233-1252`; `FL/lib/post_view.dart:1105-1131`).

**G14. Video detail downloads the whole file synchronously before mpv starts** (`RS/gpui/src/main.rs:1402-1405`; `RS/core/src/state.rs:232-242`). Flutter streams from URL. Fix: prepare off-thread with progress.

### 1.4 Video controls — P1

**G15. Controls are diagnostic, not a player.** Flutter: −10 s / play / +10 s, speed, fullscreen, seek band with times, volume, auto-hide (`FL/lib/post_view.dart:1407-1435`). Rust: Play/Pause, Stop, `hwdec` panel only (`RS/gpui/src/main.rs:1475-1572`). The egui shell already has a position slider and times (`RS/desktop/src/main.rs:557-573`) — a regression versus our own baseline.

**G16. Chrome never auto-hides and is global.** One `chrome: bool` for all posts (`RS/gpui/src/main.rs:444,1475,1689-1692`); image taps appear dead because controls exist only for video.

### 1.5 Search bar — P1

**G17. Input is good; lifecycle is not.** Already the real `text_input` with Enter submit (`RS/gpui/src/main.rs:942-958,1221-1227`). Missing: body loading/error states, last-query persistence (Flutter `FL/lib/search_view.dart:36-38,86-88`), configurable page size (Flutter default 20, `FL/lib/settings.dart:37`; Rust hardcodes 24/20 mismatch). Consider a generation guard for rapid submits.

### 1.6 Source and settings — P1

**G18. Settings parity missing.** Flutter: booru dropdown, auth-state button, settings sheet with posts-per-page, display switches (prefer sample, frosted tags, pixiv layout), fixture export, cache stats/clear (`FL/lib/search_view.dart:205-394,499-661`; `FL/lib/settings.dart:20-40`). Rust: fixed 520 px absolute panel, no preferences, persistence or cache management.

**G19. Authentication runs on the UI thread** (`RS/gpui/src/main.rs:1746`), no loading state; search does not pre-check credentials (Flutter does, `FL/lib/search_view.dart:63-67`).

**G20. Settings panel is fixed-width and not modal-looking** (`RS/gpui/src/main.rs:1009-1036`): 520 px, no scroll, clear backdrop.

### 1.7 Keyboard and mouse — P2

**G21. No detail keyboard support.** Root keys only handle settings/search (`RS/gpui/src/main.rs:1143-1237`). egui already does Escape/arrows (`RS/desktop/src/main.rs:735-755`).

**G22. No context menu, no zoom gestures.** Flutter has tile/media context menus and double-tap/pinch (`FL/lib/search_view.dart:437-490`; `FL/lib/post_view.dart:1038-1057`). Rust is left-click only.

**G23. Masked key field has broken pointer/IME geometry** (`RS/gpui/src/main.rs:67-404,1877-1895`): caret cannot be placed, IME positioning wrong, no mouse selection. Keep it (crate has no masking), fix geometry later.

**G24. Hand-rolled buttons have no accessibility roles** (`div().on_click` everywhere). Add a shared button helper with hover/disabled/role/aria-label.

### 1.8 Responsive layout — P2

**G25. Top bar cannot wrap; settings cannot shrink.** Fixed 360 px input + 520 px panel (`RS/gpui/src/main.rs:932-985,1023-1036`). Flutter uses an 85% drawer and sheets.

**G26. No grid/detail breakpoints.** Flutter forces 2 columns on mobile and max-280 on desktop (`FL/lib/search_view.dart:830,849-863`). Detail media is always 62% viewport height.

### 1.9 Smaller correctness notes

- Status bar duplicated the source label (“Sankaku · 20 posts · Sankaku · …”). **Fixed** by dropping the prefix.
- Prev/Next look enabled at the ends but silently no-op.
- Settings backdrop has no dim color.
- Error styling depends on English substring matching.
- Detail is index-based; tracking `PostId` would survive list replacement.

## 2. Widget replacement table

Reality check: only `editable_text` and `switch` exist in 0.3.0 (`CE/src/lib.rs:6-7`). “None” is a verified absence.

| Hand-rolled Rust element | gpui_ce_elements 0.3.0 match | Effort / risk |
|---|---|---|
| Search input (`RS/gpui/src/main.rs:942-958`) | Already `text_input` (`CE/src/editable_text/element.rs:75`) | None — keep |
| User field (`RS/gpui/src/main.rs:1040-1056`) | Already `text_input` | None — keep |
| Masked API-key `TextField` (`:67-404`, `:1057-1064`) | None: masking is a backlog item (`CE/src/editable_text.rs:155-163`) | Keep; M/M to fix caret/IME/pointer |
| All buttons (Search, Settings, source, Sign in/out, Play/Stop/options, hwdec, Back/Prev/Next) | None: no Button in the crate | Extract one helper with hover/disabled/role/aria-label |
| Future display-setting toggles | `BaseSwitch` + `BaseSwitchThumb` (`CE/src/switch.rs:23,136`; usage `CE/examples/switch.rs:68-88`) | S/low — adopt with settings parity |
| Settings panel + backdrop | None: no popover/dialog/sheet | Keep; M/M to make a real modal sheet |
| Video seek / posts-per-page slider | None: no Slider in crate or gpui-ce core | Hand-roll |
| Grid scroll + absolute tiles | None. gpui-ce core `list` (variable rows) / `uniform_list` (uniform rows) are not a 2D masonry | Keep custom virtualization |
| Tooltips for icon-only controls | None in crate; gpui-ce core `div().tooltip` (`GP/src/elements/div.rs:880`) | S/low |
| Context menu, tabs, checkboxes, dialogs, dropdown | None | Hand-roll |
| Multi-line text (debug JSON sheet) | `text_area` (`CE/src/editable_text/element.rs:84`) | S/low if ported |

## 3. Top 5 changes for “feels like the Flutter app”

1. **Get all media and paging I/O out of render and make progress visible.** (Partially done: thumbnails/paging are async now. Still add the Flutter-style footer: spinner, Retry, “End of results · N posts” — `FL/lib/search_view.dart:1343-1393`.)
2. **Turn detail into an overlay viewer + keyboard navigation.** Escape/Left/Right first (egui already does it), Back aligns the grid to the current post; then keep the grid mounted under the viewer, add a thumbnail strip and swipe.
3. **Make grid tiles carry Flutter's visual signature:** size/resolution/extension chips, duration and video/gif icon, AI/copyright/artist badges, “Tap to retry”. Most badges are feasible from today's `Post`; size/duration need the model extension.
4. **Fill in detail content and make tags actionable.** Tag click seeds the query (immediate), then add facts, actions, quick searches, related posts; requires extending `Post`/parsers and possibly `BooruSource::get_post`.
5. **Turn the video strip into a real player surface:** seek bar with times, ±10 s, speed, fullscreen, buffering spinner, auto-hide. The egui shell already proves the mpv calls (`RS/desktop/src/main.rs:557-573`).

Next tier: search lifecycle state machine, settings persistence/parity, responsive top bar/settings width, accessibility roles.

## 4. Bottom line

The premise that gpui_ce_elements offers buttons, sliders, scroll containers, popovers, tooltips, checkboxes, tabs or menus is not true for 0.3.0 — it ships only editable text and a switch. The search/user inputs already use the right components; the masked key field cannot. The meaningful work is async media/paging, a viewer-over-grid detail experience, Flutter-style tile/detail content, video controls, and explicit loading/error/empty states. Several fixes can be ported from the egui baseline rather than invented.

## 5. Second pass (2026-11-26, after async/paging/nav/video fixes)

Fixed since the first pass and not to be re-reported: async thumbnail workers, generation-guarded paging, grid footer states, no-preview posts, access-order LRU, detail keyboard nav + grid re-alignment, video seek/±10s/speed, extended Post fields, numeric Sankaku tag types, non-retrying 408 handling, page-size source of truth (20).

### 5.1 Detail layout spec (desktop adaptation)

| Region | Spec |
|---|---|
| Root | Full-window black; all chrome is an absolute overlay; pass the raw viewport to `detail_view`. |
| Media stage | `stage_w = window_w - (inspector_open ? 360..420 : 0)`, `stage_h = window_h`; fit with `contain_size(stage - 32, aspect)`, 16 px inset. No 900 px / 62% caps. |
| Top chrome | Absolute ~48 px translucent bar: Back, Prev/Next, N of M, source, Details toggle, fullscreen. Hidden with chrome. |
| Video chrome | Absolute bottom of the stage; existing seek/transport; auto-hide ~2.5 s while playing and idle. |
| Inspector | Wide windows: right panel 360–420 px, full height, collapsed by default, toggle via button / `I`; narrow windows: bottom sheet 45–60%. `overflow_y_scroll`; media never scrolls. |
| Chrome toggle | Media click toggles all chrome for images and video; reset `chrome = true` per post. |
| Keyboard | Esc/←/→ already; add `I` inspector, `Space` play/pause, `F` fullscreen, `[`/`]` ±10 s, `M` mute. |

Facts rows (label column 96–110 px): dimensions, type (extension + kind), size, duration, score, rating, posted date, uploader, source URL (copy), source ID, parent/children. Actions row: save, copy file URL, copy post URL, copy source, open in browser.

Tag interaction: click = search tag; Ctrl-click = add; Shift-click = exclude; right-click popover (Add/Exclude/Copy). Keep `Tag.count`; color/group by `TagKind`. Gelbooru stays General until a tag-type cache exists.

### 5.2 Guest browsing limit

Keyset responses advertise `browsing-limit-post: 200` for anonymous clients; later pages return 408. Rules:

- Do not retry 408. Parse `browsing-limit-post` and surface `browsing limit reached (N posts)`.
- Once hit, stop auto-paging; footer becomes a two-action block: "Guest browsing limit reached (N posts)" + Sign in / Retry (cooldown).
- Cap unauthenticated auto-paging at N when known (else ~10 pages/200 posts); signed-in clients skip the cap.
- Sign-in clears `more_error`, the guest cap, and retryable `thumb_failed` entries, then re-requests visible thumbnails and one page.
- Media fetches should fail fast under a known limit (no 3× retry per thumbnail).
- Page size is authoritative at 20 across `AppState`, `SearchQuery`, and `HttpBooru`.

### 5.3 Detail media state machine

`DetailMedia::{Loading, Ready(path), Failed{message, retryable}}` keyed by `(detail_gen, PostId)`. Fetch on a worker with `AppState::media_path(id, Full, is_video)`; poll with a 50 ms task; ignore stale generations. Debounce Next/Prev ~120 ms. Never call `full_path`/`video_path`/`media_path` in render. Show thumbnail/sample as a preview while loading; failure shows Retry + "Use sample" (if `sample_url`). Reuse the prepared path for the software video fallback.

### 5.4 Remaining ranked gaps

1. Detail is still a fixed stage until the spec above lands (in progress).
2. Detail media still fetched synchronously until the state machine lands (in progress).
3. Guest-limit UX beyond the basic retry gate (sign-in action, cooldown, cap) — partially done.
4. Tags inert (in progress); facts ignore new Post fields (in progress).
5. Search keeps stale results and lacks body-level loading/error states.
6. Detail chrome is global; image clicks do nothing; no auto-hide/fullscreen/mute.
7. Settings parity/persistence; sign-in is synchronous and only in Settings.
8. Transient thumbnail errors become permanent until LRU eviction.
9. Full-resolution thumbnail decode; per-frame O(n) layout scan.
10. Status errors via substring matching; div buttons lack accessibility roles.

