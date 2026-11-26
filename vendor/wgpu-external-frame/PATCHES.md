# wgpu-external-frame patch: wgpu 29 encoder/feature compatibility

Based on wgpu-external-frame 0.1.1 (crates.io). Two changes for Linux/Vulkan
shells on wgpu 29:

1. wgpu 29/30 reject mixing wgpu-encoded commands and raw HAL encoding on one
   `CommandEncoder`. The original `copy_to_texture`/`copy_into` cleared the
   destination with wgpu and recorded the raw `vkCmdCopyImage` on the same
   encoder. The patch initializes the destination with a 1×1
   `Queue::write_texture` and records the raw copy on a separate encoder.
2. `clear_texture` requires wgpu's `CLEAR_TEXTURE` feature, which GPUI's device
   does not enable; the 1×1 write has no such requirement and still establishes
   the texture's tracked layout for the raw copy and later sampling.

Remove this fork when the shell moves to a wgpu version whose importer supports
this combination.
