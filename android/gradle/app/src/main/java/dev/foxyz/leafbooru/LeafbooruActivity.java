package dev.foxyz.leafbooru;

import android.app.Activity;
import android.os.Build;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputType;
import android.text.Selection;
import android.text.TextWatcher;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceControl;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputConnectionWrapper;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;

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

    /**
     * Invisible, zero-sized EditText that owns the InputConnection for the
     * focused GPUI text field. It is created lazily on the first IME request
     * and survives until the Activity is destroyed. GPUI owns the real text;
     * the proxy only holds the current composition (see {@link #endEdit()}).
     */
    private InputProxy input;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        view = new SurfaceView(this);
        view.getHolder().addCallback(this);
        installInsetsListener();
        setContentView(view);
        installBackHandler();
        nativeRefreshRate(displayRefreshRate());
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
            android.graphics.Insets ime = insets.getInsets(WindowInsets.Type.ime());
            android.util.Log.i("Leafbooru", "insets safe=" + bars.top + "/" + bars.bottom
                    + "/" + bars.left + "/" + bars.right + " imeBottom=" + ime.bottom);
            // Physical pixels: the platform stores insets in device pixels and
            // converts with the surface scale factor.
            nativeInsets(bars.top, bars.bottom, bars.left, bars.right, ime.bottom);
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
        // First the layer-level transaction (API 31+): Surface.setFrameRate is
        // only a vote on a display mode and some OEM compositors ignore it for
        // SurfaceView layers. The transaction sets the surface's frame-rate
        // vote directly on its SurfaceControl.
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                SurfaceControl control = view.getSurfaceControl();
                if (control != null) {
                    SurfaceControl.Transaction transaction = new SurfaceControl.Transaction();
                    transaction.setFrameRate(
                            control, 120f, Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE);
                    transaction.apply();
                }
                surface.setFrameRate(120f, Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE);
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                surface.setFrameRate(120f, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
            }
        } catch (RuntimeException error) {
            android.util.Log.w("Leafbooru", "setFrameRate failed", error);
        }
    }

    /** Panel refresh rate, reported to the pacer before the render thread starts. */
    private float displayRefreshRate() {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                android.view.Display display = getDisplay();
                if (display != null) {
                    return display.getRefreshRate();
                }
            }
            return getWindowManager().getDefaultDisplay().getRefreshRate();
        } catch (RuntimeException error) {
            android.util.Log.w("Leafbooru", "refresh rate unavailable", error);
            return 60f;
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

    /**
     * Route the system back gesture/button into GPUI as Escape instead of
     * finishing the Activity. The shell decides: close sheet, leave detail or
     * settings, otherwise nothing.
     */
    @Override
    public void onBackPressed() {
        android.util.Log.i("Leafbooru", "onBackPressed");
        forwardBackToGpui();
    }

    private void installBackHandler() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            // Predictive back (targetSdk 33+) bypasses onBackPressed entirely.
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                    this::forwardBackToGpui);
        }
    }

    private void forwardBackToGpui() {
        android.util.Log.i("Leafbooru", "back forwarded to GPUI");
        nativeKey(KeyEvent.KEYCODE_BACK, KeyEvent.ACTION_DOWN, 0);
        nativeKey(KeyEvent.KEYCODE_BACK, KeyEvent.ACTION_UP, 0);
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        int action = event.getActionMasked();
        int index = event.getActionIndex();
        // Pass every active pointer: the native side derives two-finger pinch
        // samples from them, and single-pointer pans from the first one.
        int count = event.getPointerCount();
        int[] ids = new int[count];
        float[] xs = new float[count];
        float[] ys = new float[count];
        for (int i = 0; i < count; i++) {
            ids[i] = event.getPointerId(i);
            xs[i] = event.getX(i);
            ys[i] = event.getY(i);
        }
        nativeTouch(action, index, ids, xs, ys);
        return true;
    }

    // ── IME (soft keyboard) ──────────────────────────────────────────────────
    //
    // gpui_ce_mobile calls these three methods on this Activity through JNI
    // from its render thread. All UI work is posted to the UI thread. The
    // session id is a generation counter: an InputConnection created for an
    // older session rejects its callbacks, so a late IME update can never be
    // applied to a field that has since lost focus.

    /**
     * Show the soft keyboard for a focused GPUI text field.
     *
     * {@code keyboardType} follows gpui_ce_mobile's {@code KeyboardType}:
     * 0 default, 1 email, 2 phone, 3 number pad, 4 URL, 5 decimal.
     */
    public void gpuiShowKeyboard(int keyboardType, long session) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) {
                return;
            }
            if (input == null) {
                input = new InputProxy();
                input.setAlpha(0f);
                input.setBackground(null);
                input.setPadding(0, 0, 0, 0);
                input.setIncludeFontPadding(false);
                addContentView(input, new ViewGroup.LayoutParams(1, 1));
            }
            input.reset(session);
            // Single line, with correction on: a multi-line field makes the IME
            // insert a newline instead of running the editor action, and without
            // AUTO_CORRECT the keyboard offers no suggestions at all.
            int type = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_AUTO_CORRECT;
            switch (keyboardType) {
                case 1: type = InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS; break;
                case 2: type = InputType.TYPE_CLASS_PHONE; break;
                case 3: type = InputType.TYPE_CLASS_NUMBER; break;
                case 4: type = InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_VARIATION_URI; break;
                case 5: type = InputType.TYPE_CLASS_NUMBER
                        | InputType.TYPE_NUMBER_FLAG_DECIMAL; break;
                default: break;
            }
            input.setInputType(type);
            // A search action gives the IME a submit key; the InputConnection
            // turns `performEditorAction` into Return for GPUI.
            input.setImeOptions(EditorInfo.IME_ACTION_SEARCH
                    | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_FULLSCREEN);
            input.setSingleLine(true);
            input.requestFocus();
            InputMethodManager imm = inputMethodManager();
            if (imm != null) {
                imm.restartInput(input);
                boolean shown = imm.showSoftInput(input, InputMethodManager.SHOW_IMPLICIT);
                android.util.Log.i("Leafbooru", "showKeyboard type=" + keyboardType
                        + " session=" + session + " shown=" + shown
                        + " focus=" + input.hasFocus()
                        + " windowFocus=" + hasWindowFocus());
            } else {
                android.util.Log.w("Leafbooru", "showKeyboard: no InputMethodManager");
            }
        });
    }

    /** Hide the soft keyboard (focus left the field). */
    public void gpuiHideKeyboard(long session) {
        runOnUiThread(() -> {
            if (input == null) {
                return;
            }
            input.reset(session);
            InputMethodManager imm = inputMethodManager();
            if (imm != null) {
                imm.hideSoftInputFromWindow(input.getWindowToken(), 0);
            }
            input.clearFocus();
        });
    }

    /** Restart the IME session after GPUI finished a composition. */
    public void gpuiResetComposition(long session) {
        runOnUiThread(() -> {
            if (input == null) {
                return;
            }
            input.reset(session);
            InputMethodManager imm = inputMethodManager();
            if (imm != null) {
                imm.restartInput(input);
            }
        });
    }

    /**
     * GPUI publishes its focused document here after every IME update.
     *
     * The proxy intentionally holds only the current composition, because the
     * InputConnection reports its whole buffer as the event text (kind 0/1)
     * and GPUI applies that to the focused selection. Mirroring the whole
     * document into the proxy would therefore resend the entire field on every
     * commit. The method must exist, however: gpui_ce_mobile calls it on every
     * frame and does not clear a pending JNI exception, so a missing method
     * would poison the render thread's JNI environment.
     */
    public void gpuiUpdateInputSnapshot(long session, String text, int selectionStart,
            int selectionEnd, int markedStart, int markedEnd, long generation) {
        // Composition-only proxy: nothing to apply. See the comment above.
    }

    private InputMethodManager inputMethodManager() {
        return (InputMethodManager) getSystemService(INPUT_METHOD_SERVICE);
    }

    /**
     * Focusable, invisible EditText used only to own an InputConnection.
     *
     * Its text is not the document: it receives the IME's composing text, and
     * is cleared after each commit. When it is empty, a delete is forwarded as
     * a surrounding-text delete of one code point so backspace still works
     * against GPUI's real text.
     */
    private final class InputProxy extends EditText {
        private long session;
        private int depth;
        private boolean marked;

        InputProxy() {
            super(LeafbooruActivity.this);
            addTextChangedListener(new TextWatcher() {
                public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
                public void onTextChanged(CharSequence s, int start, int before, int count) {}
                public void afterTextChanged(Editable text) {
                    // Hardware keyboards edit the widget directly, outside its
                    // InputConnection. IME mutations are batched by depth below.
                    if (depth == 0) { depth++; endEdit(); }
                }
            });
            // The IME's search/done key (and Enter on keyboards that route it
            // through the editor action) means "submit" for the query field.
            setOnEditorActionListener((v, actionId, event) -> {
                nativeKey(KeyEvent.KEYCODE_ENTER, KeyEvent.ACTION_DOWN, 0);
                nativeKey(KeyEvent.KEYCODE_ENTER, KeyEvent.ACTION_UP, 0);
                return true;
            });
        }

        @Override
        public boolean onKeyDown(int code, KeyEvent event) {
            if (code == KeyEvent.KEYCODE_DEL && getText().length() == 0 && !marked) {
                nativeIme(session, 3, "", 1, 0);
                return true;
            }
            // Hardware keyboards reach the widget, not the InputConnection; a
            // single-line field would otherwise swallow Enter.
            if (code == KeyEvent.KEYCODE_ENTER) {
                nativeKey(KeyEvent.KEYCODE_ENTER, event.getAction(), 0);
                return true;
            }
            return super.onKeyDown(code, event);
        }



        void reset(long nextSession) {
            depth++;
            getText().clear();
            marked = false;
            session = nextSession;
            depth = 0;
        }

        private void endEdit() {
            if (--depth != 0) return;
            Editable text = getText();
            boolean composing = BaseInputConnection.getComposingSpanStart(text) >= 0;
            if (composing || marked || text.length() > 0) {
                nativeIme(session, composing ? 0 : 1, text.toString(),
                        Math.max(0, Selection.getSelectionStart(text)),
                        Math.max(0, Selection.getSelectionEnd(text)));
                marked = composing;
                if (!composing) {
                    depth++;
                    text.clear();
                    depth--;
                }
            }
        }

        @Override
        public boolean onKeyPreIme(int code, KeyEvent event) {
            if (code == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_UP) {
                nativeIme(session, 5, "", 0, 0);
            }
            return super.onKeyPreIme(code, event);
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo info) {
            InputConnection connection = super.onCreateInputConnection(info);
            if (connection == null) return null;
            final long connectionSession = session;
            return new InputConnectionWrapper(connection, false) {
                @Override public boolean beginBatchEdit() {
                    if (connectionSession != session) return false;
                    depth++;
                    return super.beginBatchEdit();
                }
                @Override public boolean endBatchEdit() {
                    if (connectionSession != session) return false;
                    boolean result = super.endBatchEdit();
                    if (depth > 0) endEdit();
                    return result;
                }
                @Override public boolean setComposingText(CharSequence text, int cursor) {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.setComposingText(text, cursor); }
                    finally { endEdit(); }
                }
                @Override public boolean setComposingRegion(int start, int end) {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.setComposingRegion(start, end); }
                    finally { endEdit(); }
                }
                @Override public boolean finishComposingText() {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.finishComposingText(); }
                    finally { endEdit(); }
                }
                @Override public boolean commitText(CharSequence text, int cursor) {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.commitText(text, cursor); }
                    finally { endEdit(); }
                }
                @Override public boolean setSelection(int start, int end) {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.setSelection(start, end); }
                    finally { endEdit(); }
                }
                @Override public boolean deleteSurroundingText(int before, int after) {
                    if (connectionSession != session) return false;
                    if (getText().length() == 0 && !marked) {
                        nativeIme(session, 2, "", before, after);
                        return true;
                    }
                    depth++;
                    try { return super.deleteSurroundingText(before, after); }
                    finally { endEdit(); }
                }
                @Override public boolean deleteSurroundingTextInCodePoints(int before, int after) {
                    if (connectionSession != session) return false;
                    if (getText().length() == 0 && !marked) {
                        nativeIme(session, 3, "", before, after);
                        return true;
                    }
                    depth++;
                    try { return super.deleteSurroundingTextInCodePoints(before, after); }
                    finally { endEdit(); }
                }
                @Override public boolean sendKeyEvent(KeyEvent event) {
                    if (connectionSession != session) return false;
                    if (event.getKeyCode() == KeyEvent.KEYCODE_DEL) {
                        if (event.getAction() == KeyEvent.ACTION_DOWN) deleteSurroundingText(1, 0);
                        return true;
                    }
                    if (event.getKeyCode() == KeyEvent.KEYCODE_ENTER) {
                        // Enter submits the query; forward it to GPUI instead of
                        // committing a newline into the field.
                        nativeKey(event.getKeyCode(), event.getAction(), 0);
                        return true;
                    }
                    return super.sendKeyEvent(event);
                }
                @Override public boolean performEditorAction(int action) {
                    if (connectionSession != session) return false;
                    // Search/Done/Next/Go all mean "submit" for the query field.
                    finishComposingText();
                    nativeKey(KeyEvent.KEYCODE_ENTER, KeyEvent.ACTION_DOWN, 0);
                    nativeKey(KeyEvent.KEYCODE_ENTER, KeyEvent.ACTION_UP, 0);
                    return true;
                }
            };
        }
    }

    private static native void nativeStart(long hostId, Activity activity, String filesDir);
    private static native void nativeRefreshRate(float hz);
    private static native void nativeInsets(int top, int bottom, int left, int right, int imeBottom);
    private static native void nativeSurfaceCreated(long hostId, Surface surface, float scale);
    private static native void nativeSurfaceDestroyed(long hostId);
    private static native void nativeResumed(long hostId);
    private static native void nativePaused(long hostId);
    private static native void nativeDestroyed(long hostId);
    private static native void nativeTouch(int action, int index, int[] ids, float[] xs, float[] ys);
    private static native void nativeKey(int keyCode, int action, int metaState);
    private static native void nativeConfigurationChanged(int uiMode);
    /** IME update from {@link InputProxy}; queued for the render thread. */
    private static native void nativeIme(long session, int kind, String text, int start, int end);
}
