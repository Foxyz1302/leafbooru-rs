package dev.foxyz.leafbooru;

import android.app.Activity;
import android.os.Bundle;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;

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
        setContentView(view);
        nativeStart(HOST_ID, this);
    }

    private float density() {
        return getResources().getDisplayMetrics().density;
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        nativeSurfaceCreated(HOST_ID, holder.getSurface(), density());
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        nativeSurfaceCreated(HOST_ID, holder.getSurface(), density());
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

    private static native void nativeStart(long hostId, Activity activity);
    private static native void nativeSurfaceCreated(long hostId, Surface surface, float scale);
    private static native void nativeSurfaceDestroyed(long hostId);
    private static native void nativeResumed(long hostId);
    private static native void nativePaused(long hostId);
    private static native void nativeDestroyed(long hostId);
    private static native void nativeTouch(int action, int index, float x, float y);
    private static native void nativeKey(int keyCode, int action, int metaState);
    private static native void nativeConfigurationChanged(int uiMode);
}
