//! Android AVIF thumbnail fallback.
//!
//! `leafbooru-app` is built for Android with `default-features = false`, which
//! drops `leafbooru-core`'s `avif-native` feature (dav1d is a desktop
//! pkg-config dependency). Sankaku `preview_url` thumbnails are AVIF, so
//! without a decoder every such tile reads "Image unavailable".
//!
//! Android 12+ decodes AVIF in the platform (`BitmapFactory`). The host
//! installs a transcoder at startup; it decodes the preview sub-sampled to
//! roughly tile size and writes a cheap sidecar next to the cached AVIF (JPEG
//! for opaque previews, PNG only when the source has alpha), and the normal
//! path-based `ImgResourceLoader` pipeline takes over from there. Keeping the
//! file path (instead of building a `RenderImage` here) is deliberate:
//! `WaterfallGrid` owns LRU eviction and `Window::drop_image` for path-loaded
//! images, and it has no public API to adopt an externally decoded image, so a
//! `RenderImage` would leak sprite-atlas tiles while scrolling.
//!
//! The sidecar suffixes changed from the original full-resolution
//! `.decoded.png` so those stale (expensive) files are never picked up again;
//! they age out through the media cache's LRU.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Decode `src` (an AVIF file) and write a cheap sidecar to `dst`. Implemented
/// by the Android host over JNI. `false` means "this device cannot decode it".
type Transcoder = fn(&Path, &Path) -> bool;

static TRANSCODER: OnceLock<Transcoder> = OnceLock::new();

/// Install the platform AVIF transcoder (Android host, once at startup).
///
/// Desktop builds never call this; the desktop feature set decodes AVIF in
/// `leafbooru-core` and the worker never transcodes.
pub fn set_avif_transcoder(transcoder: Transcoder) {
    let _ = TRANSCODER.set(transcoder);
}

/// Replace an AVIF thumbnail path with a cached sidecar decoded by the
/// platform. Non-AVIF files and already-transcoded files pass through
/// untouched; without an installed transcoder (desktop) the path is returned
/// unchanged.
///
/// Reachable crate-wide so the detail view's ambient previews can use the same
/// cache instead of waiting for the full image.
pub(crate) fn transcode_if_needed(path: PathBuf) -> Result<PathBuf, String> {
    let Some(transcoder) = TRANSCODER.get().copied() else {
        return Ok(path);
    };
    if !is_avif(&path) {
        return Ok(path);
    }
    // Distinct suffixes: never equal to the source path, even when a source
    // mislabels AVIF bytes with a `.png` extension. Opaque previews (the
    // common case) become JPEG; only previews with an alpha channel stay PNG,
    // under a separate name so the old full-resolution `.decoded.png`
    // sidecars are never reused. Must match `AvifDecoder.alphaSibling`.
    let jpeg = path.with_extension("decoded.jpg");
    let alpha_png = path.with_extension("decoded.alpha.png");
    if let Some(cached) = existing_sidecar(&jpeg).or_else(|| existing_sidecar(&alpha_png)) {
        return Ok(cached);
    }
    if !transcoder(&path, &jpeg) {
        return Err("AVIF preview could not be decoded on this device".to_owned());
    }
    // The platform transcoder chooses JPEG or PNG based on the decoded
    // bitmap's alpha channel; re-check both paths it may have written.
    existing_sidecar(&jpeg)
        .or_else(|| existing_sidecar(&alpha_png))
        .ok_or_else(|| "AVIF preview transcode produced no sidecar".to_owned())
}

/// A zero-length or missing sidecar means "not transcoded yet" (the writer
/// renames into place, so a visible file is complete).
fn existing_sidecar(path: &Path) -> Option<PathBuf> {
    path.metadata()
        .is_ok_and(|meta| meta.len() > 0)
        .then(|| path.to_owned())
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
