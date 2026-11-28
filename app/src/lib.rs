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
pub mod titlebar;
pub mod top_bar;

pub use model::{AppModel, SourceChoice};
pub use root::AppRoot;

use std::sync::Arc;

use gpui::*;

/// Build the shared model and open the application window.
pub fn open_shell(cx: &mut App) {
    // Dark by default: the app is a media browser and the dark palette is the
    // intended look (the old shell was dark-only too).
    gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
    // gpui-component paints (and clips) the window surface with this radius;
    // at 0 the window is square whatever the app paints on top of it.
    gpui_kit::component::Theme::global_mut(cx).window_radius = px(crate::top_bar::WINDOW_RADIUS);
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
        // Client-decorated windows own their shape: an alpha window lets the
        // root paint rounded corners (and the shadow the WM no longer draws).
        #[cfg(target_os = "linux")]
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let (handle, _) = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| AppRoot::new(model, window, cx))
    })
    .expect("failed to open the leafbooru window");
    // Whole-pixel rounded corners: the root paints the same radius and keeps
    // its content a frame inside it, so the surface's own corners are the only
    // thing the compositor has to round.
    #[cfg(target_os = "linux")]
    {
        let radius = px(crate::top_bar::WINDOW_RADIUS);
        let corners = Corners {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        };
        let _ = handle.update(cx, |_, window, _| window.set_client_corner_radii(corners));
    }
}
