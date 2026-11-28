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
 * decodes AVIF in {@link BitmapFactory}; this class decodes the preview at a
 * size that matches the grid tile and re-encodes it as a cheap sidecar that
 * the normal GPUI image loader can read:
 *
 * <ul>
 *   <li>opaque previews (the common case) become JPEG, quality
 *       {@value #JPEG_QUALITY};</li>
 *   <li>previews whose decoded bitmap has an alpha channel become PNG at a
 *       distinct {@code .decoded.alpha.png} sibling, so transparency is not
 *       flattened against black.</li>
 * </ul>
 *
 * <p>Expected saving: the previous version decoded at full resolution
 * ({@code inPreferredConfig = ARGB_8888}, no {@code inSampleSize}) and wrote
 * PNG. A 2000x3000 preview allocated a ~24 MB bitmap and produced a multi-MB
 * PNG, all on the thumbnail worker. Decoding with {@code inSampleSize} so the
 * long side is at most ~2x {@value #TARGET_LONG_SIDE_PX} keeps the bitmap
 * around 1.2 MB, and JPEG q{@value #JPEG_QUALITY} makes the sidecar tens of
 * KB. That is what removes the first-scroll stalls on Sankaku.
 *
 * <p>Residual cost, paid once per preview (the sidecar is cached next to the
 * source): one subsampled AVIF decode, one JPEG/PNG encode, then the GPU
 * image loader's normal decode of the sidecar.
 *
 * <p>Called by JNI from a thumbnail worker thread, never the UI thread. Any
 * failure (unsupported OS version, corrupt file, out of memory) returns
 * {@code false} so the tile keeps its existing "failed" state. The method name
 * is kept for the JNI binding in {@code android/src/host.rs}.
 */
public final class AvifDecoder {
    private static final String TAG = "Leafbooru";

    /**
     * Longest side decoded for a tile, in device pixels. The grid's largest
     * tile extent is ~280 px; 2x that is plenty even at phone pixel ratios and
     * keeps the transient bitmap small.
     */
    private static final int TARGET_LONG_SIDE_PX = 560;

    /** JPEG quality: visually indistinguishable at tile size, much cheaper. */
    private static final int JPEG_QUALITY = 82;

    private AvifDecoder() {}

    /**
     * Decodes the AVIF file at {@code srcPath} and writes a size-appropriate,
     * cheaply encoded sidecar.
     *
     * <p>Opaque previews are written as JPEG to {@code dstPath}. Previews with
     * alpha are written as PNG to the {@code .alpha.png} sibling of
     * {@code dstPath} (the Rust side checks both paths).
     *
     * @return {@code true} when a complete sidecar was written, {@code false}
     *         otherwise
     */
    public static boolean transcodeToPng(String srcPath, String dstPath) {
        File dst = new File(dstPath);
        File tmp = null;
        Bitmap bitmap = null;
        try {
            // First pass: bounds only, no pixel allocation, so the real decode
            // can sub-sample. AVIF previews are often 2000 px+, and decoding
            // them at full resolution is what made first scroll expensive.
            BitmapFactory.Options bounds = new BitmapFactory.Options();
            bounds.inJustDecodeBounds = true;
            BitmapFactory.decodeFile(srcPath, bounds);
            if (bounds.outWidth <= 0 || bounds.outHeight <= 0) {
                Log.w(TAG, "AVIF bounds decode returned no size");
                return false;
            }
            int longSide = Math.max(bounds.outWidth, bounds.outHeight);
            // Largest power-of-two sample size that keeps the long side at or
            // above the target; the decoded long side lands in
            // [TARGET, 2 * TARGET), which is "roughly tile size * 2".
            int sampleSize = 1;
            while (longSide / (sampleSize * 2) >= TARGET_LONG_SIDE_PX) {
                sampleSize *= 2;
            }

            BitmapFactory.Options options = new BitmapFactory.Options();
            options.inPreferredConfig = Bitmap.Config.ARGB_8888;
            options.inSampleSize = sampleSize;
            bitmap = BitmapFactory.decodeFile(srcPath, options);
            if (bitmap == null) {
                Log.w(TAG, "AVIF decode returned null");
                return false;
            }

            // `hasAlpha` is set from the source's alpha channel (false for
            // opaque AVIF/JPEG-like content). A false positive only costs a
            // PNG encode for that preview; it never loses pixels.
            boolean alpha = bitmap.hasAlpha();
            File outFile = alpha ? alphaSibling(dst) : dst;
            Bitmap.CompressFormat format =
                    alpha ? Bitmap.CompressFormat.PNG : Bitmap.CompressFormat.JPEG;
            int quality = alpha ? 100 : JPEG_QUALITY;

            // The cache directory already exists (the source file is in it).
            // A unique temp name keeps two workers decoding the same id from
            // clobbering each other, and the rename makes the sidecar appear
            // complete for readers.
            File dir = outFile.getAbsoluteFile().getParentFile();
            if (dir == null || !dir.isDirectory()) {
                Log.w(TAG, "AVIF sidecar directory is missing");
                return false;
            }
            // `.tmp` keeps the in-progress file invisible to the media cache's
            // LRU prune (it skips `.tmp` entries).
            tmp = File.createTempFile("avif-", ".tmp", dir);
            try (FileOutputStream out = new FileOutputStream(tmp)) {
                if (!bitmap.compress(format, quality, out)) {
                    Log.w(TAG, "AVIF re-encode failed");
                    return false;
                }
                // Flush + fsync before the rename: a sidecar that appears under
                // its final name is always complete, even across a crash.
                // fsync is best-effort: a few filesystems report failure even
                // though close+rename still publish the complete bytes, and
                // losing the sidecar for that would be worse than not syncing.
                out.flush();
                try {
                    out.getFD().sync();
                } catch (java.io.SyncFailedException syncFailed) {
                    Log.w(TAG, "AVIF sidecar fsync failed", syncFailed);
                }
            }
            if (!tmp.renameTo(outFile)) {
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

    /**
     * {@code X.decoded.jpg} -> {@code X.decoded.alpha.png}. Must stay in sync
     * with {@code path.with_extension("decoded.alpha.png")} in
     * {@code app/src/grid_view/avif.rs}.
     */
    private static File alphaSibling(File jpegDst) {
        String name = jpegDst.getName();
        int dot = name.lastIndexOf('.');
        String stem = dot > 0 ? name.substring(0, dot) : name;
        return new File(jpegDst.getParentFile(), stem + ".alpha.png");
    }
}
