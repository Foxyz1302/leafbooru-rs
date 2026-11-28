//! leafbooru GPUI application: thin wiring over core + leaf-widgets + leaf-media.
//!
//! Entry points:
//! - Desktop: `main.rs` calls `gpui_kit::application().with_assets(...).run(open_shell)`.
//! - Android: the host JNI layer calls [`open_shell`] from `gpui-mobile`'s
//!   embedded application callback.

pub mod detail_view;
pub mod grid_view;
pub mod model;
pub mod root;
pub mod settings;
#[cfg(target_os = "linux")]
pub mod titlebar;

pub use model::{AppModel, SourceChoice};
pub use root::AppRoot;

use std::sync::Arc;

use gpui::*;

/// Build the shared model and open the application window.
pub fn open_shell(cx: &mut App) {
    // Dark by default: the app is a media browser and the dark palette is the
    // intended look (the old shell was dark-only too).
    gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
    let model = Arc::new(AppModel::new().expect("initialise leafbooru (settings/media cache dirs)"));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1220.), px(860.)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("leafbooru".into()),
            ..Default::default()
        }),
        // Linux compositors support client-side decorations: draw the titlebar
        // and window buttons ourselves (see `titlebar`). Other platforms keep
        // the default decorated window.
        #[cfg(target_os = "linux")]
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| AppRoot::new(model, window, cx))
    })
    .expect("failed to open the leafbooru window");
}
