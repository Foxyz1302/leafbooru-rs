fn main() {
    #[cfg(not(target_os = "android"))]
    leafbooru_gpui::run_desktop();
}
