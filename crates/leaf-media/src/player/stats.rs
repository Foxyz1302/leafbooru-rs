//! Cheap playback/decoder snapshot for diagnostics overlays.
//!
//! [`VideoPlayer::stats`] reads a handful of scalar mpv properties plus the
//! player's own last-frame timings, so a perf HUD can show what the decoder
//! is really doing (frame rate, resolution, codec, hardware vs software
//! decoding, dropped frames, cache) and where each frame's time goes
//! (render worker vs UI upload). Every read is best-effort and non-blocking;
//! call it a few times per second, never in a per-frame paint path.

use super::VideoPlayer;

/// Point-in-time playback and decoder state, gathered from scalar mpv
/// properties.
///
/// Every field is best-effort: it is `None`/0 until mpv reports it, and stays
/// that way when the property does not apply to the current file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VideoStats {
    /// Frame rate declared by the container (`container-fps`).
    pub container_fps: Option<f64>,
    /// Frame rate mpv is actually feeding the display (`estimated-vf-fps`).
    /// This is the more useful number for judging playback smoothness.
    pub display_fps: Option<f64>,
    /// Decoded picture width (`dwidth`), `0` while unknown.
    pub width: u32,
    /// Decoded picture height (`dheight`), `0` while unknown.
    pub height: u32,
    /// Video codec name (`video-codec`), e.g. `"h264 (High)"`.
    pub codec: Option<String>,
    /// Decoded pixel format (`video-format`), e.g. `"yuv420p"`.
    pub pixel_format: Option<String>,
    /// Active decoder (`hwdec-current`): `"no"` means software. Android's
    /// copy-back decoder reports `"mediacodec-copy"`; the requested mode is
    /// visible in mpv's `hwdec` property if a fallback needs diagnosing.
    pub hwdec: Option<String>,
    /// Video bitrate in bits/second (`video-bitrate`).
    pub bitrate: Option<f64>,
    /// Frames dropped by the video output (`frame-drop-count`).
    pub frame_drops: u64,
    /// Frames dropped inside the decoder (`decoder-frame-drop-count`).
    pub decoder_drops: u64,
    /// Seconds of media buffered ahead of the playhead
    /// (`demuxer-cache-time` minus the current position).
    pub cache_ahead_secs: Option<f64>,
    /// Cache fill percentage 0–100 (`cache-buffering-state`); `None` when the
    /// cache is not filling.
    pub cache_percent: Option<u32>,
    /// mpv is stalling to buffer (`paused-for-cache`, or no frame yet).
    pub buffering: bool,
    /// Wall time the render worker spent on the last finished frame, in
    /// milliseconds — mpv's decode, YUV→RGB scaling and the BGRA conversion
    /// all run off the UI thread, so this is the producer side of the cost.
    /// `None` until a frame has been rendered.
    pub render_ms: Option<f64>,
    /// Wall time the UI thread spent uploading the last frame into the
    /// dynamic texture, in milliseconds — the consumer side. Compare with
    /// [`render_ms`](Self::render_ms) to see which side bounds the frame
    /// rate.
    pub upload_ms: Option<f64>,
}

impl VideoStats {
    /// Frame rate worth displaying: the rate mpv is actually outputting,
    /// falling back to the container rate. `None` until mpv reports one.
    pub fn effective_fps(&self) -> Option<f64> {
        [self.display_fps, self.container_fps]
            .into_iter()
            .flatten()
            .find(|fps| fps.is_finite() && *fps > 0.0)
    }

    /// True when a hardware decoder is active (`hwdec-current` is anything
    /// other than `"no"`/empty).
    pub fn is_hardware_decoding(&self) -> bool {
        matches!(
            self.hwdec.as_deref(),
            Some(hwdec) if !hwdec.is_empty() && !hwdec.eq_ignore_ascii_case("no")
        )
    }

    /// All dropped frames (video output plus decoder).
    pub fn total_drops(&self) -> u64 {
        self.frame_drops.saturating_add(self.decoder_drops)
    }
}

impl VideoPlayer {
    /// Read a cheap playback/decoder snapshot for diagnostics.
    ///
    /// Each property read is best-effort and non-blocking. Intended for a few
    /// calls per second (e.g. a 2 Hz perf HUD), not the render hot path.
    pub fn stats(&mut self) -> VideoStats {
        let engine = &self.engine;
        let get_i = |name: &str| engine.get_property::<i64>(name).ok();
        let get_f = |name: &str| engine.get_property::<f64>(name).ok();
        let get_s = |name: &str| engine.get_property::<String>(name).ok();
        let get_b = |name: &str| engine.get_property::<bool>(name).ok();

        let width = get_i("dwidth")
            .filter(|width| *width > 0)
            .map(|width| width as u32)
            .unwrap_or(0);
        let height = get_i("dheight")
            .filter(|height| *height > 0)
            .map(|height| height as u32)
            .unwrap_or(0);

        // `demuxer-cache-time` is the timestamp of the end of the cache, so
        // convert it to "seconds ahead of the playhead" for a readable HUD.
        let position = engine.position().unwrap_or(0.0);
        let cache_ahead_secs = get_f("demuxer-cache-time")
            .map(|cache_end| (cache_end - position).max(0.0));

        let render_micros = self.shared.render_micros();
        let upload_micros = self.upload_micros;

        VideoStats {
            container_fps: get_f("container-fps").filter(|fps| fps.is_finite() && *fps > 0.0),
            display_fps: get_f("estimated-vf-fps").filter(|fps| fps.is_finite() && *fps > 0.0),
            width,
            height,
            codec: get_s("video-codec").filter(|codec| !codec.is_empty()),
            pixel_format: get_s("video-format").filter(|format| !format.is_empty()),
            hwdec: get_s("hwdec-current").filter(|hwdec| !hwdec.is_empty()),
            bitrate: get_f("video-bitrate").filter(|bitrate| bitrate.is_finite() && *bitrate > 0.0),
            frame_drops: get_i("frame-drop-count").unwrap_or(0).max(0) as u64,
            decoder_drops: get_i("decoder-frame-drop-count")
                .unwrap_or(0)
                .max(0) as u64,
            cache_ahead_secs,
            cache_percent: get_i("cache-buffering-state")
                .filter(|percent| *percent > 0)
                .map(|percent| percent.min(100) as u32),
            buffering: get_b("paused-for-cache").unwrap_or(false) || !self.has_frame(),
            render_ms: (render_micros > 0).then(|| render_micros as f64 / 1000.0),
            upload_ms: (upload_micros > 0).then(|| upload_micros as f64 / 1000.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_fps_prefers_display_rate_then_falls_back() {
        let mut stats = VideoStats::default();
        assert_eq!(stats.effective_fps(), None);

        stats.container_fps = Some(24.0);
        assert_eq!(stats.effective_fps(), Some(24.0));

        stats.display_fps = Some(29.97);
        assert_eq!(stats.effective_fps(), Some(29.97));
    }

    #[test]
    fn effective_fps_ignores_non_positive_and_non_finite_rates() {
        let mut stats = VideoStats::default();
        stats.display_fps = Some(f64::NAN);
        stats.container_fps = Some(0.0);
        assert_eq!(stats.effective_fps(), None);

        stats.container_fps = Some(f64::INFINITY);
        assert_eq!(stats.effective_fps(), None);

        // A bad display rate must not hide a valid container rate.
        stats.display_fps = Some(-1.0);
        stats.container_fps = Some(60.0);
        assert_eq!(stats.effective_fps(), Some(60.0));
    }

    #[test]
    fn hardware_decoder_detection() {
        let mut stats = VideoStats::default();
        assert!(!stats.is_hardware_decoding());

        stats.hwdec = Some("no".to_owned());
        assert!(!stats.is_hardware_decoding());

        stats.hwdec = Some(String::new());
        assert!(!stats.is_hardware_decoding());

        stats.hwdec = Some("vaapi".to_owned());
        assert!(stats.is_hardware_decoding());

        // Android copy-back hardware decoding still counts as hardware.
        stats.hwdec = Some("mediacodec-copy".to_owned());
        assert!(stats.is_hardware_decoding());
        stats.hwdec = Some("mediacodec".to_owned());
        assert!(stats.is_hardware_decoding());
    }

    #[test]
    fn total_drops_saturates() {
        let mut stats = VideoStats::default();
        stats.frame_drops = 3;
        stats.decoder_drops = 4;
        assert_eq!(stats.total_drops(), 7);

        stats.frame_drops = u64::MAX;
        assert_eq!(stats.total_drops(), u64::MAX);
    }
}
