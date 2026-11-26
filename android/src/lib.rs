//! Android entry crate stub. See `README.md` for the documented build path.
//!
//! The shared core is already target-agnostic; this crate only proves the
//! dependency edge compiles on the host today.

use leafbooru_core::FixtureSource;

pub fn synthetic_post_count() -> usize {
    FixtureSource::new(180).len()
}

#[cfg(test)]
mod tests {
    #[test]
    fn core_is_reusable_from_the_android_crate() {
        assert_eq!(super::synthetic_post_count(), 180);
    }
}
