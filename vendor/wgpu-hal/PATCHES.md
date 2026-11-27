# wgpu-hal patch: VK_EXT_image_drm_format_modifier

Based on wgpu-hal 29.0.4 (crates.io). wgpu-hal 30 enables this optional Vulkan
device extension in `vulkan/adapter.rs`; 29 does not. Without it, importing a
tiled DMA-BUF (e.g. NVIDIA block-linear video frames) into a wgpu texture fails
with "Vulkan device does not enable VK_EXT_image_drm_format_modifier" even
though the physical device supports it.

Patch: the same optional-extension push as wgpu-hal 30, guarded by
`supports_extension`. Remove this fork when the shell moves to wgpu 30.

# wgpu-hal patch: Windows-only swapchain acquire fence

Also in `vulkan/swapchain/native.rs`. wgpu-hal 29 creates a fence per swapchain
and waits on it after every `vkAcquireNextImageKHR` on all platforms; wgpu-hal
30 only creates that fence on Windows, where it throttles DXGI acquisition.
On Android the wait was part of every frame's block time (see
docs/14-ANDROID-FPS-RESEARCH.md), costing up to a full present interval.

Patch: create the fence only on Windows, and guard destroy/wait/reset with a
null check; non-Windows passes `vk::Fence::null()` to acquire. Same behavior
as wgpu-hal 30. Remove this fork when the shell moves to wgpu 30.
