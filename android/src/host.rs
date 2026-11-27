//! JNI glue between `LeafbooruActivity.java` and
//! `gpui_ce_mobile::android::host`.
//!
//! The Java side calls these from the UI thread; `host` queues everything for
//! the render thread. `set_activity` must run before `start`.
//!
//! jni 0.22 native methods take `EnvUnowned` and upgrade it with `with_env`;
//! the JVM has already attached the calling thread.

use gpui::{App, AppContext};
use gpui_mobile::android::{host, init_logger, jni as platform_jni};
use jni::{
    EnvUnowned, Outcome,
    objects::{JClass, JObject},
    sys::{jfloat, jint, jlong},
};

/// Starts the render thread and registers the window builder. Called once per
/// Activity creation, but `host::start` is idempotent.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeStart<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    host_id: jlong,
    activity: JObject<'caller>,
) {
    init_logger();
    platform_jni::install_panic_hook();

    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        if let Err(err) = host::set_activity(env, host_id as u64, &activity) {
            log::error!("set_activity failed: {err}");
        }
        Ok(())
    });
    match outcome.into_outcome() {
        Outcome::Ok(()) => {}
        Outcome::Err(err) => log::error!("nativeStart JNI error: {err}"),
        Outcome::Panic(_) => log::error!("nativeStart panicked"),
    }

    host::start(|_app: &mut App| {
        host::on_open_window(|_host, app: &mut App| {
            let options = gpui::WindowOptions {
                titlebar: None,
                ..Default::default()
            };
            if let Err(err) =
                app.open_window(options, |_window, cx| cx.new(crate::app::LeafApp::new))
            {
                log::error!("open_window failed: {err:#}");
            }
        });
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeSurfaceCreated<'caller>(
    unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    host_id: jlong,
    surface: JObject<'caller>,
    scale: jfloat,
) {
    let raw_env = unowned_env.as_raw();
    let Some(window) = (unsafe {
        ndk::native_window::NativeWindow::from_surface(raw_env.cast(), surface.as_raw())
    }) else {
        log::error!("surfaceCreated: ANativeWindow_fromSurface returned null");
        return;
    };
    host::surface_created(host_id as u64, window, scale);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeSurfaceDestroyed<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    host_id: jlong,
) {
    host::surface_destroyed(host_id as u64);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeResumed<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    host_id: jlong,
) {
    host::resumed(host_id as u64);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativePaused<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    host_id: jlong,
) {
    host::paused(host_id as u64);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeDestroyed<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    host_id: jlong,
) {
    host::host_destroyed(host_id as u64);
}

/// Single-pointer touch. `action` is `MotionEvent.getActionMasked()`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeTouch<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    action: jint,
    index: jint,
    x: jfloat,
    y: jfloat,
) {
    let pointers = [host::Pointer { id: 0, x, y }];
    host::motion_event(action as u32, index.max(0) as usize, &pointers);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeKey<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    key_code: jint,
    action: jint,
    meta_state: jint,
) {
    host::key(key_code, action, meta_state);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeConfigurationChanged<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    ui_mode: jint,
) {
    host::configuration_changed(ui_mode);
}
