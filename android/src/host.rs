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
    objects::{JClass, JObject, JString},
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
    files_dir: JString<'caller>,
) {
    init_logger();
    platform_jni::install_panic_hook();

    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        // reqwest/rustls on Android verifies TLS through the platform, which
        // needs the JVM and an application Context before the first request.
        // The worker thread does not have a JNI env of its own, so do it here.
        match env
            .call_method(
                &activity,
                jni::jni_str!("getApplicationContext"),
                jni::jni_sig!("()Landroid/content/Context;"),
                &[],
            )
            .and_then(|value| value.l())
        {
            Ok(context) => {
                if let Err(err) =
                    rustls_platform_verifier::android::init_with_env(env, context)
                {
                    log::error!("rustls platform verifier init failed: {err}");
                }
            }
            Err(err) => log::error!("getApplicationContext failed: {err}"),
        }

        // Android has no XDG dirs. Point the core at app-private storage
        // before anything reads settings or the media cache.
        let dir = files_dir.to_string();
        if dir.starts_with('/') {
            let root = std::path::Path::new(&dir);
            let cache = root
                .parent()
                .map(|parent| parent.join("cache"))
                .unwrap_or_else(|| root.join("cache"));
            // SAFETY: called once from Activity.onCreate before the render
            // thread starts and before any other thread reads these variables.
            unsafe {
                std::env::set_var("LEAFBOORU_CONFIG_DIR", root);
                std::env::set_var("LEAFBOORU_CACHE_DIR", cache);
            }
        }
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
                app.open_window(options, |_window, cx| leafbooru_gpui::open_shell(cx))
            {
                log::error!("open_window failed: {err:#}");
            }

            // docs/16 E2: set this to true (and rebuild) to clear the
            // swapchain to a solid colour every frame instead of drawing the
            // scene, which measures the full-size present/GPU floor.
            const SKIP_SCENE_FOR_PRESENT_FLOOR: bool = false;
            if SKIP_SCENE_FOR_PRESENT_FLOOR {
                gpui_ce_wgpu::set_skip_scene(true);
                log::info!("present-floor measurement: scene drawing disabled");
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
    log::info!("nativeKey code={key_code} action={action}");
    host::key(key_code, action, meta_state);
}

/// IME update from `LeafbooruActivity.InputProxy`, called on the Java UI thread.
///
/// The event is queued for the render thread; nothing touches GPUI here. `kind`
/// follows `gpui_ce_mobile`'s contract: 0 composing, 1 commit, 2
/// delete-surrounding, 3 delete-in-code-points, 4 done/dismiss, 5 back/close,
/// 6 selection. `start`/`end` are UTF-16 offsets, except for kinds 2/3 where
/// they are the before/after deletion counts.
///
/// The Java declaration has no generation argument; host-level IME events are
/// generation 0 (the crate's `host::ime_event`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeIme<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    session: jlong,
    kind: jint,
    text: JString<'caller>,
    start: jint,
    end: jint,
) {
    let text = if text.is_null() {
        String::new()
    } else {
        text.to_string()
    };
    host::ime_event(
        session.max(0) as u64,
        kind,
        text,
        start.max(0) as usize,
        end.max(0) as usize,
    );
}

/// Panel refresh rate reported from Java before the render thread starts.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeRefreshRate<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    hz: jfloat,
) {
    gpui_mobile::set_refresh_rate(hz);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeInsets<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    top: jint,
    bottom: jint,
    left: jint,
    right: jint,
    ime_bottom: jint,
) {
    let safe = gpui_mobile::android::SafeAreaInsets {
        top: top.max(0) as f32,
        bottom: bottom.max(0) as f32,
        left: left.max(0) as f32,
        right: right.max(0) as f32,
    };
    let ime = gpui_mobile::android::SafeAreaInsets {
        bottom: ime_bottom.max(0) as f32,
        ..Default::default()
    };
    gpui_mobile::android::host::update_insets(safe, ime);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeConfigurationChanged<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    ui_mode: jint,
) {
    host::configuration_changed(ui_mode);
}
