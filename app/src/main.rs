fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut gpui::App| {
            gpui_kit::init(cx);
            leafbooru_app::open_shell(cx);
        });
}
