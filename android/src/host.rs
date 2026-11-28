//! JNI glue between `LeafbooruActivity.java` and the vendored
//! `gpui_mobile::android::host` backend.
//!
//! The Java side calls these from the UI thread; `host` queues everything for
//! the render thread. `set_activity` must run before `start`.
//!
//! jni 0.22 native methods take `EnvUnowned` and upgrade it with `with_env`;
//! the JVM has already attached the calling thread.

use std::sync::OnceLock;

use gpui::App;
use gpui_mobile::android::{host, init_logger, jni as platform_jni};
use jni::{
    EnvUnowned, Outcome,
    objects::{Global, JClass, JFloatArray, JIntArray, JObject, JString},
    sys::{jfloat, jint, jlong},
};

/// Global reference to `dev.foxyz.leafbooru.AvifDecoder`, resolved through the
/// Activity's class loader while `nativeStart` still has one. A lazy
/// `FindClass` from a thumbnail worker would only search the boot class loader
/// and never find app classes.
static AVIF_DECODER_CLASS: OnceLock<Global<JClass<'static>>> = OnceLock::new();

/// The process JVM, captured while `nativeStart` has an `Env` (thumbnail
/// workers attach to it later).
static ANDROID_JVM: OnceLock<jni::JavaVM> = OnceLock::new();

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
                if let Err(err) = rustls_platform_verifier::android::init_with_env(env, context) {
                    log::error!("rustls platform verifier init failed: {err}");
                }
            }
            Err(err) => log::error!("getApplicationContext failed: {err}"),
        }

        // Cache the platform AVIF decoder class through the Activity's class
        // loader (see `AVIF_DECODER_CLASS`). Thumbnail workers cannot do this
        // themselves from a native thread.
        if let Ok(vm) = env.get_java_vm() {
            let _ = ANDROID_JVM.set(vm);
        }
        match load_avif_decoder(env, &activity) {
            Ok(class) => {
                let _ = AVIF_DECODER_CLASS.set(class);
            }
            Err(err) => log::warn!("AVIF decoder class unavailable: {err}"),
        }
        leafbooru_app::grid_view::set_avif_transcoder(transcode_avif_thumbnail);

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

    host::start_with_assets(gpui_kit::assets::Assets, |app: &mut App| {
        // gpui-kit layers first: component Root hosts sheets/dialogs/toasts.
        gpui_kit::init(app);
        // Text inputs use the platform's selection handles and edit menu.
        gpui_kit::component::input::set_native_touch_selection(true, app);

        host::on_open_window(|_host, app: &mut App| {
            // `open_shell` opens the window itself; `gpui_kit::open_window`
            // mounts the component Root around the app view.
            leafbooru_app::open_shell(app);
        });
    });
}

/// Resolve `AvifDecoder` through the Activity's class loader and keep a global
/// reference. See [`AVIF_DECODER_CLASS`].
fn load_avif_decoder(
    env: &mut jni::Env<'_>,
    activity: &JObject<'_>,
) -> jni::errors::Result<Global<JClass<'static>>> {
    let loader = env
        .call_method(
            activity,
            jni::jni_str!("getClassLoader"),
            jni::jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )?
        .l()?;
    let name = env.new_string("dev.foxyz.leafbooru.AvifDecoder")?;
    let class = env
        .call_method(
            &loader,
            jni::jni_str!("loadClass"),
            jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
            &[jni::JValue::from(&name)],
        )?
        .l()?;
    let class = env.cast_local::<JClass>(class)?;
    env.new_global_ref(class)
}

/// JNI side of the AVIF thumbnail fallback: decode `src` with Android's
/// platform decoder and write a PNG sidecar at `dst`.
///
/// Runs on a thumbnail worker thread, which is attached to the JVM for the
/// duration of the call. Any failure returns `false` so the tile keeps its
/// existing error state.
fn transcode_avif_thumbnail(src: &std::path::Path, dst: &std::path::Path) -> bool {
    let (Some(class), Some(src), Some(dst)) =
        (AVIF_DECODER_CLASS.get(), src.to_str(), dst.to_str())
    else {
        return false;
    };
    let Some(vm) = ANDROID_JVM.get() else {
        log::warn!("AVIF transcode: JVM not captured at startup");
        return false;
    };
    let result = vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        let src = env.new_string(src)?;
        let dst = env.new_string(dst)?;
        env.call_static_method(
            class,
            jni::jni_str!("transcodeToPng"),
            jni::jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Z"),
            &[jni::JValue::from(&src), jni::JValue::from(&dst)],
        )?
        .z()
    });
    match result {
        Ok(decoded) => decoded,
        Err(err) => {
            log::warn!("AVIF transcode JNI call failed: {err}");
            false
        }
    }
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

/// Touch input. `action` is `MotionEvent.getActionMasked()`, `index` is
/// `getActionIndex()`, and the arrays list every pointer in index order
/// (`getPointerId(i)`, `getX(i)`, `getY(i)`) so two-finger pinches reach the
/// backend intact.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeTouch<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    action: jint,
    index: jint,
    ids: JIntArray<'caller>,
    xs: JFloatArray<'caller>,
    ys: JFloatArray<'caller>,
) {
    let pointers = unowned_env.with_env(|env| -> jni::errors::Result<Vec<host::Pointer>> {
        let count = ids.len(env)?;
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut id_buf = vec![0i32; count];
        let mut x_buf = vec![0f32; count];
        let mut y_buf = vec![0f32; count];
        ids.get_region(env, 0, &mut id_buf)?;
        xs.get_region(env, 0, &mut x_buf)?;
        ys.get_region(env, 0, &mut y_buf)?;
        Ok((0..count)
            .map(|i| host::Pointer {
                id: id_buf[i],
                x: x_buf[i],
                y: y_buf[i],
            })
            .collect())
    });
    match pointers.into_outcome() {
        Outcome::Ok(pointers) if !pointers.is_empty() => {
            host::motion_event(action as u32, index.max(0) as usize, &pointers);
        }
        Outcome::Ok(_) => {}
        Outcome::Err(err) => log::error!("nativeTouch JNI error: {err}"),
        Outcome::Panic(_) => log::error!("nativeTouch panicked"),
    }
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

/// IME update from `LeafbooruActivity.InputProxy`, called on the Java UI thread.
///
/// The event is queued for the render thread; nothing touches GPUI here. `kind`
/// follows the backend's contract: 0 composing, 1 commit, 2 delete-surrounding,
/// 3 delete-in-code-points, 4 done/dismiss, 5 back/close, 6 selection.
/// `start`/`end` are UTF-16 offsets, except for kinds 2/3 where they are the
/// before/after deletion counts.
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
///
/// The vendored backend requests the peak refresh rate itself through
/// `ANativeWindow_setFrameRate`; this entry point is kept for the Java host
/// contract and only records the value.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeRefreshRate<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    hz: jfloat,
) {
    log::info!("display refresh rate reported: {hz} Hz");
}

/// Safe-area insets reported from Java (physical pixels).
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
    host::update_insets(safe, ime);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxyz_leafbooru_LeafbooruActivity_nativeConfigurationChanged<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    ui_mode: jint,
) {
    host::configuration_changed(ui_mode);
}
