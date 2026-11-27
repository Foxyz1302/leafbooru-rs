package dev.foxyz.leafbooru;

import android.app.Activity;
import android.os.Build;
import android.os.Bundle;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.WindowInsets;

/**
 * Host Activity for the leafbooru GPUI shell.
 *
 * A plain Activity owning a SurfaceView; GPUI runs on the native library's
 * own render thread. The host id identifies this Activity instance to the
 * platform so lifecycle callbacks (surface in/out, pause, destroy) can be
 * routed without touching GPUI from the UI thread.
 */
public class LeafbooruActivity extends Activity implements SurfaceHolder.Callback {
    private static final long HOST_ID = 1;

    static {
        System.loadLibrary("leafbooru_android");
    }

    private SurfaceView view;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        view = new SurfaceView(this);
        view.getHolder().addCallback(this);
        installInsetsListener();
        setContentView(view);
        nativeStart(HOST_ID, this, getFilesDir().getAbsolutePath());
    }

    /**
     * Publishes safe-area insets in dp (== GPUI logical px, since the platform
     * scale factor is the display density). Without this the status bar covers
     * the top row.
     */
    private void installInsetsListener() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return;
        }
        view.setOnApplyWindowInsetsListener((v, insets) -> {
            android.graphics.Insets bars = insets.getInsets(
                    WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            float density = density();
            nativeInsets(
                    Math.round(bars.top / density),
                    Math.round(bars.bottom / density),
                    Math.round(bars.left / density),
                    Math.round(bars.right / density));
            return insets;
        });
    }

    private float density() {
        return getResources().getDisplayMetrics().density;
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        requestHighFrameRate(holder.getSurface());
        nativeSurfaceCreated(HOST_ID, holder.getSurface(), density());
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        requestHighFrameRate(holder.getSurface());
        nativeSurfaceCreated(HOST_ID, holder.getSurface(), density());
    }

    /** The NDK path's API-level probe fails on newer Android; ask from Java. */
    private void requestHighFrameRate(Surface surface) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return;
        }
        try {
            surface.setFrameRate(120f, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
        } catch (RuntimeException error) {
            android.util.Log.w("Leafbooru", "setFrameRate failed", error);
        }
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        nativeSurfaceDestroyed(HOST_ID);
    }

    @Override
    protected void onResume() {
        super.onResume();
        nativeResumed(HOST_ID);
    }

    @Override
    protected void onPause() {
        nativePaused(HOST_ID);
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        if (isFinishing()) {
            nativeDestroyed(HOST_ID);
        }
        super.onDestroy();
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        int action = event.getActionMasked();
        int index = event.getActionIndex();
        nativeTouch(action, index, event.getX(index), event.getY(index));
        return true;
    }

    private static native void nativeStart(long hostId, Activity activity, String filesDir);
    private static native void nativeInsets(int top, int bottom, int left, int right);
    private static native void nativeSurfaceCreated(long hostId, Surface surface, float scale);
    private static native void nativeSurfaceDestroyed(long hostId);
    private static native void nativeResumed(long hostId);
    private static native void nativePaused(long hostId);
    private static native void nativeDestroyed(long hostId);
    private static native void nativeTouch(int action, int index, float x, float y);
    private static native void nativeKey(int keyCode, int action, int metaState);
    private static native void nativeConfigurationChanged(int uiMode);
}
