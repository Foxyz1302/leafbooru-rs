# wgpu-hal patch: VK_EXT_image_drm_format_modifier

Based on wgpu-hal 29.0.4 (crates.io). wgpu-hal 30 enables this optional Vulkan
device extension in `vulkan/adapter.rs`; 29 does not. Without it, importing a
tiled DMA-BUF (e.g. NVIDIA block-linear video frames) into a wgpu texture fails
with "Vulkan device does not enable VK_EXT_image_drm_format_modifier" even
though the physical device supports it.

Patch: the same optional-extension push as wgpu-hal 30, guarded by
`supports_extension`. Remove this fork when the shell moves to wgpu 30.
