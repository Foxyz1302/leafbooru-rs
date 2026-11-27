//! Android entry crate for leafbooru.
//!
//! The Java `LeafbooruActivity` owns a `SurfaceView`; `host.rs` translates its
//! JNI callbacks into `gpui_ce_mobile::android::host` calls. GPUI runs on the
//! backend's process-lived render thread, so Activity recreation does not
//! rebuild the app.
//!
//! Current state: G0/G1 spike — a static, scrollable grid to prove the stack on
//! the device. Core content and video come next.

#![cfg_attr(target_os = "android", allow(unsafe_code))]

#[cfg(target_os = "android")]
mod app;
#[cfg(target_os = "android")]
pub mod host;

/// `gpui_ce_mobile` links `android-activity`, which needs this symbol.
///
/// leafbooru uses the host-driven path (plain `Activity` + `SurfaceView`, see
/// `host.rs`), so the NativeActivity entry is never invoked. The upstream
/// example defines the same symbol for the same reason.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(_app: android_activity::AndroidApp) {
    log::warn!("android_main called: this build uses the host-driven Activity path");
}

/// Host-side smoke test: the crate is part of the workspace and must keep
/// checking on the desktop toolchain too.
#[cfg(not(target_os = "android"))]
pub fn platform_name() -> &'static str {
    "android-spike-host-stub"
}
