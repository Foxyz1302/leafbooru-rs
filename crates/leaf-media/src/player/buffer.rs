//! Cache/buffer introspection for the player.
//!
//! `demuxer-cache-time` is the timestamp of the last buffered frame; mpv warns
//! it can be unavailable (then this reports 0). `paused-for-cache` is the
//! reliable "waiting for data" signal; `cache-buffering-state` is a 0-100 fill
//! value that only exists while the cache is buffering.

use super::VideoPlayer;

impl VideoPlayer {
    /// Seconds of media buffered ahead of the play position.
    pub fn buffered_ahead(&self) -> f64 {
        let cache_time = self
            .engine
            .get_property::<f64>("demuxer-cache-time")
            .unwrap_or(0.0);
        (cache_time - self.position()).max(0.0)
    }

    /// mpv is paused waiting for the cache (or no first frame has arrived).
    pub fn is_buffering(&self) -> bool {
        !self.has_frame()
            || self
                .engine
                .get_property::<bool>("paused-for-cache")
                .unwrap_or(false)
    }

    /// 0-100 fill state of the cache while buffering (0 otherwise/unknown).
    pub fn cache_percent(&self) -> u8 {
        self.engine
            .get_property::<i64>("cache-buffering-state")
            .ok()
            .map(|value| value.clamp(0, 100) as u8)
            .unwrap_or(0)
    }
}
