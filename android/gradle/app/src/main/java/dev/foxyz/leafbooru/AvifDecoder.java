package dev.foxyz.leafbooru;

import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.util.Log;

import java.io.File;
import java.io.FileOutputStream;

/**
 * Platform AVIF decoder for the Rust thumbnail workers.
 *
 * <p>{@code leafbooru-app} is built for Android without dav1d, so the Rust
 * image crate cannot decode Sankaku's AVIF previews. Android 12+ (API 31)
 * decodes AVIF in {@link BitmapFactory}; this class re-encodes the decoded
 * frame as a PNG sidecar that the normal GPUI image loader can read.
 *
 * <p>Called by JNI from a thumbnail worker thread, never the UI thread. Any
 * failure (unsupported OS version, corrupt file, out of memory) returns
 * {@code false} so the tile keeps its existing "failed" state.
 */
public final class AvifDecoder {
    private static final String TAG = "Leafbooru";

    private AvifDecoder() {}

    /**
     * Decodes the AVIF file at {@code srcPath} and writes it as a PNG to
     * {@code dstPath}.
     *
     * @return {@code true} when a complete PNG was written, {@code false}
     *         otherwise
     */
    public static boolean transcodeToPng(String srcPath, String dstPath) {
        File dst = new File(dstPath);
        File tmp = null;
        Bitmap bitmap = null;
        try {
            BitmapFactory.Options options = new BitmapFactory.Options();
            options.inPreferredConfig = Bitmap.Config.ARGB_8888;
            bitmap = BitmapFactory.decodeFile(srcPath, options);
            if (bitmap == null) {
                Log.w(TAG, "AVIF decode returned null");
                return false;
            }
            // The cache directory already exists (the source file is in it).
            // A unique temp name keeps two workers decoding the same id from
            // clobbering each other, and the rename makes the sidecar appear
            // complete for readers.
            File dir = dst.getAbsoluteFile().getParentFile();
            // `.tmp` keeps the in-progress file invisible to the media cache's
            // LRU prune (it skips `.tmp` entries).
            tmp = File.createTempFile("avif-", ".tmp", dir);
            try (FileOutputStream out = new FileOutputStream(tmp)) {
                if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)) {
                    Log.w(TAG, "AVIF PNG re-encode failed");
                    return false;
                }
            }
            if (!tmp.renameTo(dst)) {
                Log.w(TAG, "AVIF sidecar rename failed");
                return false;
            }
            return true;
        } catch (Throwable error) {
            Log.w(TAG, "AVIF transcode failed", error);
            return false;
        } finally {
            if (bitmap != null) {
                bitmap.recycle();
            }
            if (tmp != null && tmp.exists()) {
                // Renamed on success (so it no longer exists); remove a
                // partial sidecar after a failure.
                //noinspection ResultOfMethodCallIgnored
                tmp.delete();
            }
        }
    }
}
