//! Android AVIF thumbnail fallback.
//!
//! `leafbooru-app` is built for Android with `default-features = false`, which
//! drops `leafbooru-core`'s `avif-native` feature (dav1d is a desktop
//! pkg-config dependency). Sankaku `preview_url` thumbnails are AVIF, so
//! without a decoder every such tile reads "Image unavailable".
//!
//! Android 12+ decodes AVIF in the platform (`BitmapFactory`). The host
//! installs a transcoder at startup; it writes a PNG sidecar next to the cached
//! AVIF and the normal path-based `ImgResourceLoader` pipeline takes over from
//! there. Keeping the file path (instead of building a `RenderImage` here) is
//! deliberate: `WaterfallGrid` owns LRU eviction and `Window::drop_image` for
//! path-loaded images, and it has no public API to adopt an externally decoded
//! image, so a `RenderImage` would leak sprite-atlas tiles while scrolling.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Decode `src` (an AVIF file) and write a PNG to `dst`. Implemented by the
/// Android host over JNI. `false` means "this device cannot decode it".
type Transcoder = fn(&Path, &Path) -> bool;

static TRANSCODER: OnceLock<Transcoder> = OnceLock::new();

/// Install the platform AVIF transcoder (Android host, once at startup).
///
/// Desktop builds never call this; the desktop feature set decodes AVIF in
/// `leafbooru-core` and the worker never transcodes.
pub fn set_avif_transcoder(transcoder: Transcoder) {
    let _ = TRANSCODER.set(transcoder);
}

/// Replace an AVIF thumbnail path with a cached PNG sidecar decoded by the
/// platform. Non-AVIF files and already-transcoded files pass through
/// untouched; without an installed transcoder (desktop) the path is returned
/// unchanged.
pub(super) fn transcode_if_needed(path: PathBuf) -> Result<PathBuf, String> {
    let Some(transcoder) = TRANSCODER.get().copied() else {
        return Ok(path);
    };
    if !is_avif(&path) {
        return Ok(path);
    }
    // A distinct suffix: never equal to the source path, even when a source
    // mislabels AVIF bytes with a `.png` extension.
    let decoded = path.with_extension("decoded.png");
    if decoded.metadata().is_ok_and(|meta| meta.len() > 0) {
        return Ok(decoded);
    }
    if transcoder(&path, &decoded) {
        Ok(decoded)
    } else {
        Err("AVIF preview could not be decoded on this device".to_owned())
    }
}

/// ISO-BMFF still image with an AVIF brand. MP4 video also starts with
/// `ftyp`, so only the AVIF brands qualify.
fn is_avif(path: &Path) -> bool {
    use std::io::Read;

    let mut header = [0u8; 12];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    &header[4..8] == b"ftyp" && matches!(&header[8..12], b"avif" | b"avis")
}
